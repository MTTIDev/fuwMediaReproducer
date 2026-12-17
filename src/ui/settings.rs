//! Modern two-pane `egui::Modal` Settings dialog and Delete confirmation modal.

use eframe::egui::{
    self, pos2, vec2, Align, Align2, Color32, CornerRadius, CursorIcon, Id, Layout, Margin, Modal,
    Rect, RichText, ScrollArea, Sense, Stroke, StrokeKind, UiBuilder,
};

use crate::i18n::{Language, Texts};
use crate::media::MediaItem;
use crate::settings::{
    AppSettings, ImageFilterPref, ImageOpenZoom, StoryboardDensity, ThemeMode, VideoEnhanceMode,
};
use crate::theme::{self, DARK_PALETTE, LIGHT_PALETTE, Icon};
use crate::ui::widgets::{
    icon_button, keycap, keycap_width, mono_badge, row_divider, section_card, segmented_control,
    setting_row_inline, setting_row_stacked, studio_slider, toggle_switch,
};
use crate::ui::SettingsTab;

#[derive(Debug, Clone, Copy)]
pub struct SettingsLayoutMetrics {
    pub modal_rect: Rect,
    pub header_rect: Rect,
    pub sidebar_rect: Rect,
    pub right_rect: Rect,
    pub tab_rects: [Rect; 5],
    pub content_rect: Rect,
}

#[derive(Default)]
pub struct SettingsActions {
    pub close: bool,
    pub settings_changed: bool,
    pub scrub_changed: bool,
    pub theme_changed: bool,
    pub reset_hud_positions: bool,
    pub open_default_setup: bool,
    pub set_language: Option<Language>,
    pub layout: Option<SettingsLayoutMetrics>,
}

#[allow(clippy::too_many_arguments)]
pub fn render_settings_modal(
    ctx: &egui::Context,
    open: &mut bool,
    tab: &mut SettingsTab,
    lang: Language,
    t: &Texts,
    settings: &mut AppSettings,
) -> SettingsActions {
    let mut act = SettingsActions::default();
    if !*open {
        return act;
    }

    let p = theme::palette();
    let screen = ctx.viewport_rect();
    let max_w = (screen.width() - 40.0).max(400.0);
    let modal_w = (screen.width() - 48.0).clamp(560.0_f32.min(max_w), 820.0_f32.min(max_w));
    let max_h = (screen.height() - 40.0).max(320.0);
    let modal_h = (screen.height() - 56.0).clamp(400.0_f32.min(max_h), 580.0_f32.min(max_h));

    let m_resp = Modal::new(Id::unique("studio_settings_modal"))
        .backdrop_color(p.backdrop)
        .frame(theme::modal_frame())
        .show(ctx, |ui| {
            let (modal_rect, _) = ui.allocate_exact_size(vec2(modal_w, modal_h), Sense::hover());
            let ppp = ctx.pixels_per_point();

            let hdr_h = 52.0_f32;
            let sidebar_w = if modal_w < 650.0 { 176.0_f32 } else { 204.0_f32 };
            let hdr_rect = Rect::from_min_size(modal_rect.min, vec2(modal_w, hdr_h));
            let body_rect =
                Rect::from_min_max(pos2(modal_rect.left(), modal_rect.top() + hdr_h), modal_rect.max);
            let sidebar_rect =
                Rect::from_min_size(body_rect.min, vec2(sidebar_w, body_rect.height()));
            let right_rect = Rect::from_min_max(
                pos2(sidebar_rect.right(), body_rect.top()),
                body_rect.max,
            );

            // Paint left rail fill inset by 1 px on outer bottom/left edges to keep modal stroke crisp.
            let sidebar_bg = Rect::from_min_max(
                pos2(sidebar_rect.left() + 1.0, sidebar_rect.top()),
                pos2(sidebar_rect.right(), sidebar_rect.bottom() - 1.0),
            );
            ui.painter().rect_filled(
                sidebar_bg,
                CornerRadius {
                    nw: 0,
                    ne: 0,
                    sw: theme::R_MODAL.saturating_sub(1),
                    se: 0,
                },
                p.base,
            );
            theme::paint_bottom_hairline(
                ui.painter(),
                Rect::from_min_max(
                    pos2(hdr_rect.left() + 1.0, hdr_rect.top()),
                    pos2(hdr_rect.right() - 1.0, hdr_rect.bottom()),
                ),
                ppp,
            );
            theme::paint_left_hairline(
                ui.painter(),
                Rect::from_min_max(
                    right_rect.min,
                    pos2(right_rect.right(), right_rect.bottom() - 1.0),
                ),
                ppp,
            );

            // Header bar (locked to hdr_rect)
            ui.scope_builder(
                UiBuilder::new()
                    .max_rect(hdr_rect.shrink2(vec2(20.0, 10.0)))
                    .layout(Layout::left_to_right(Align::Center)),
                |ui| {
                    ui.spacing_mut().item_spacing.x = 10.0;
                    let (badge_r, _) = ui.allocate_exact_size(vec2(28.0, 28.0), Sense::hover());
                    ui.painter()
                        .rect_filled(badge_r, CornerRadius::same(8), p.accent_tint);
                    theme::paint_icon(
                        ui.painter(),
                        badge_r.shrink(6.0),
                        Icon::Settings,
                        if p.is_dark { p.accent_hover } else { p.accent },
                    );
                    ui.label(
                        RichText::new(t.settings_modal_title)
                            .font(theme::font_semibold(16.0))
                            .color(p.text_hi),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if icon_button(ui, Icon::Close, t.discard_btn, false).clicked() {
                            act.close = true;
                        }
                    });
                },
            );

            // Left navigation rail (strictly vertical inside sidebar_rect)
            let mut tab_rects = [Rect::NOTHING; 5];
            ui.scope_builder(
                UiBuilder::new()
                    .max_rect(sidebar_rect.shrink(12.0))
                    .layout(Layout::top_down(Align::Min)),
                |ui| {
                    ui.set_clip_rect(sidebar_rect);
                    ui.spacing_mut().item_spacing = vec2(8.0, 4.0);
                    let nav_icons = [
                        Icon::Settings,
                        Icon::Viewer,
                        Icon::Filmstrip,
                        Icon::Keyboard,
                        Icon::Shield,
                    ];
                    for (idx, item_tab) in SettingsTab::ALL.iter().enumerate() {
                        let active = *tab == *item_tab;
                        let (r, resp) = ui.allocate_exact_size(
                            vec2(ui.available_width(), 38.0),
                            Sense::click(),
                        );
                        tab_rects[idx] = r;
                        if resp.hovered() {
                            ctx.set_cursor_icon(CursorIcon::PointingHand);
                        }
                        if resp.clicked() {
                            *tab = *item_tab;
                        }
                        if active {
                            ui.painter().rect(
                                r,
                                CornerRadius::same(9),
                                p.surface_1,
                                Stroke::new(1.0, p.hairline),
                                StrokeKind::Inside,
                            );
                            ui.painter().rect_filled(
                                Rect::from_min_size(
                                    pos2(r.left() + 4.0, r.top() + 9.0),
                                    vec2(3.0, r.height() - 18.0),
                                ),
                                CornerRadius::same(2),
                                p.accent,
                            );
                        } else if resp.hovered() {
                            ui.painter()
                                .rect_filled(r, CornerRadius::same(9), p.hover);
                        }
                        let fg = if active || resp.hovered() {
                            p.text_hi
                        } else {
                            p.text_mid
                        };
                        let icon_fg = if active { p.accent } else { fg };
                        let ir = Rect::from_center_size(
                            pos2(r.left() + 20.0, r.center().y),
                            vec2(16.0, 16.0),
                        );
                        theme::paint_icon(ui.painter(), ir, nav_icons[idx], icon_fg);
                        ui.painter().text(
                            pos2(r.left() + 38.0, r.center().y),
                            Align2::LEFT_CENTER,
                            t.settings_tabs[idx],
                            if active {
                                theme::font_semibold(13.0)
                            } else {
                                theme::font_medium(12.5)
                            },
                            fg,
                        );
                    }
                },
            );

            // Right scrollable pane (strictly vertical inside right_inner)
            let mut content_rect = Rect::NOTHING;
            let right_inner = Rect::from_min_max(
                pos2(right_rect.left() + 24.0, right_rect.top() + 18.0),
                pos2(right_rect.right() - 20.0, right_rect.bottom() - 16.0),
            );
            ui.scope_builder(
                UiBuilder::new()
                    .max_rect(right_inner)
                    .layout(Layout::top_down(Align::Min)),
                |ui| {
                    ui.set_clip_rect(right_rect);
                    ui.spacing_mut().item_spacing = vec2(8.0, 6.0);
                    let scroll_inner_w = (right_inner.width() - 8.0).max(200.0);
                    ScrollArea::vertical()
                        .id_salt(("settings_tab_scroll", tab.index()))
                        .auto_shrink([false, false])
                        .max_width(right_inner.width())
                        .max_height(right_inner.height())
                        .show(ui, |ui| {
                            let inner_resp = ui.vertical(|ui| {
                                ui.set_width(scroll_inner_w);
                                render_tab_body(ui, *tab, lang, t, settings, &mut act);
                            });
                            content_rect = inner_resp.response.rect;
                        });
                },
            );

            act.layout = Some(SettingsLayoutMetrics {
                modal_rect,
                header_rect: hdr_rect,
                sidebar_rect,
                right_rect,
                tab_rects,
                content_rect,
            });
        });

    if m_resp.should_close() || act.close {
        *open = false;
    }
    act
}

fn render_theme_card(
    ui: &mut egui::Ui,
    w: f32,
    label: &str,
    selected: bool,
    preview_palette: &theme::ThemePalette,
) -> bool {
    let p = theme::palette();
    let h = 92.0;
    let (card_r, resp) = ui.allocate_exact_size(vec2(w, h), Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }

    let bg = if selected {
        p.accent_tint
    } else if resp.hovered() {
        p.surface_3
    } else {
        p.surface_2
    };
    let border = if selected {
        Stroke::new(2.0, p.accent)
    } else if resp.hovered() {
        Stroke::new(1.0, p.hairline_strong)
    } else {
        Stroke::new(1.0, p.hairline)
    };
    ui.painter()
        .rect(card_r, CornerRadius::same(10), bg, border, StrokeKind::Inside);

    // Mini studio window preview inside card top.
    let mini_r = Rect::from_min_max(
        pos2(card_r.left() + 10.0, card_r.top() + 9.0),
        pos2(card_r.right() - 10.0, card_r.bottom() - 28.0),
    );
    ui.painter().rect(
        mini_r,
        CornerRadius::same(6),
        preview_palette.canvas,
        Stroke::new(1.0, preview_palette.hairline_strong),
        StrokeKind::Inside,
    );
    let top_bar_r = Rect::from_min_size(mini_r.min, vec2(mini_r.width(), 11.0));
    ui.painter().rect_filled(
        top_bar_r,
        CornerRadius {
            nw: 6,
            ne: 6,
            sw: 0,
            se: 0,
        },
        preview_palette.base,
    );
    ui.painter().circle_filled(
        pos2(top_bar_r.left() + 8.0, top_bar_r.center().y),
        2.5,
        preview_palette.accent,
    );
    let mini_hud = Rect::from_center_size(
        pos2(mini_r.center().x, mini_r.bottom() - 10.0),
        vec2((mini_r.width() * 0.62).max(40.0), 10.0),
    );
    ui.painter().rect_filled(
        mini_hud,
        CornerRadius::same(4),
        preview_palette.surface_2,
    );
    ui.painter().rect_filled(
        Rect::from_min_size(
            pos2(mini_hud.left() + 6.0, mini_hud.center().y - 1.5),
            vec2(mini_hud.width() * 0.5, 3.0),
        ),
        CornerRadius::same(2),
        preview_palette.accent,
    );

    // Label + icon row on bottom
    let bot_y = card_r.bottom() - 14.0;
    let icon = if preview_palette.is_dark {
        Icon::Moon
    } else {
        Icon::Sun
    };
    theme::paint_icon(
        ui.painter(),
        Rect::from_center_size(pos2(card_r.left() + 18.0, bot_y), vec2(13.0, 13.0)),
        icon,
        if selected { p.accent } else { p.text_mid },
    );
    ui.painter().text(
        pos2(card_r.left() + 30.0, bot_y),
        Align2::LEFT_CENTER,
        label,
        theme::font_semibold(12.5),
        p.text_hi,
    );
    if selected {
        let chk_c = pos2(card_r.right() - 18.0, bot_y);
        ui.painter().circle_filled(chk_c, 7.5, p.accent);
        theme::paint_icon(
            ui.painter(),
            Rect::from_center_size(chk_c, vec2(9.0, 9.0)),
            Icon::Check,
            Color32::WHITE,
        );
    }

    resp.clicked()
}

fn render_tab_body(
    ui: &mut egui::Ui,
    tab: SettingsTab,
    lang: Language,
    t: &Texts,
    settings: &mut AppSettings,
    act: &mut SettingsActions,
) {
    let p = theme::palette();
    let idx = tab.index();

    ui.label(
        RichText::new(t.settings_tabs[idx])
            .font(theme::font_semibold(17.0))
            .color(p.text_hi),
    );
    ui.add_space(3.0);
    ui.add(
        egui::Label::new(
            RichText::new(t.settings_tab_subtitles[idx])
                .font(egui::FontId::proportional(12.0))
                .color(p.text_mid),
        )
        .wrap(),
    );
    ui.add_space(16.0);

    match tab {
        SettingsTab::General => {
            section_card(ui, t.settings_appearance_heading, |ui| {
                ui.add(
                    egui::Label::new(
                        RichText::new(t.theme_desc)
                            .font(egui::FontId::proportional(11.5))
                            .color(p.text_mid),
                    )
                    .wrap(),
                );
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    let gap = 12.0;
                    ui.spacing_mut().item_spacing.x = gap;
                    let card_w = ((ui.available_width() - gap) * 0.5).floor().max(110.0);
                    if render_theme_card(
                        ui,
                        card_w,
                        t.theme_dark,
                        settings.theme_mode == ThemeMode::Dark,
                        &DARK_PALETTE,
                    ) && settings.theme_mode != ThemeMode::Dark
                    {
                        settings.theme_mode = ThemeMode::Dark;
                        act.settings_changed = true;
                        act.theme_changed = true;
                    }
                    if render_theme_card(
                        ui,
                        card_w,
                        t.theme_light,
                        settings.theme_mode == ThemeMode::Light,
                        &LIGHT_PALETTE,
                    ) && settings.theme_mode != ThemeMode::Light
                    {
                        settings.theme_mode = ThemeMode::Light;
                        act.settings_changed = true;
                        act.theme_changed = true;
                    }
                });
            });

            ui.add_space(12.0);
            section_card(ui, "", |ui| {
                setting_row_inline(
                    ui,
                    t.settings_language_heading,
                    t.language_desc,
                    162.0,
                    |ui| {
                        let mut l = lang;
                        if segmented_control(
                            ui,
                            "set_lang",
                            &mut l,
                            &[(Language::En, "English"), (Language::Es, "Español")],
                        ) {
                            act.set_language = Some(l);
                        }
                    },
                );
                row_divider(ui);
                setting_row_inline(ui, t.reset_bars_label, t.reset_bars_desc, 124.0, |ui| {
                    let btn = ui.add(
                        egui::Button::new(
                            RichText::new(t.reset_bars_btn)
                                .font(theme::font_medium(12.0))
                                .color(p.text_hi),
                        )
                        .fill(p.surface_2)
                        .stroke(Stroke::new(1.0, p.hairline_strong))
                        .corner_radius(CornerRadius::same(theme::R_CTRL)),
                    );
                    if btn.hovered() {
                        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                    }
                    if btn.clicked() {
                        act.reset_hud_positions = true;
                    }
                });
                row_divider(ui);
                setting_row_inline(
                    ui,
                    t.skip_delete_setting_label,
                    t.skip_delete_desc,
                    48.0,
                    |ui| {
                        if toggle_switch(ui, &mut settings.skip_delete_confirm).changed() {
                            act.settings_changed = true;
                        }
                    },
                );
                row_divider(ui);
                setting_row_inline(
                    ui,
                    t.default_setup_row_label,
                    t.default_setup_row_desc,
                    148.0,
                    |ui| {
                        let btn = ui.add(
                            egui::Button::new(
                                RichText::new(t.default_setup_row_btn)
                                    .font(theme::font_medium(12.0))
                                    .color(p.text_hi),
                            )
                            .fill(p.surface_2)
                            .stroke(Stroke::new(1.0, p.hairline_strong))
                            .corner_radius(CornerRadius::same(theme::R_CTRL)),
                        );
                        if btn.hovered() {
                            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                        }
                        if btn.clicked() {
                            act.open_default_setup = true;
                        }
                    },
                );
            });
        }
        SettingsTab::Images => {
            section_card(ui, t.settings_images_heading, |ui| {
                setting_row_inline(
                    ui,
                    t.image_filter_label,
                    t.image_filter_desc,
                    190.0,
                    |ui| {
                        if segmented_control(
                            ui,
                            "set_img_filter",
                            &mut settings.image_filter,
                            &[
                                (ImageFilterPref::SharpLanczos, t.image_filter_options[0]),
                                (ImageFilterPref::PixelNearest, t.image_filter_options[1]),
                            ],
                        ) {
                            act.settings_changed = true;
                        }
                    },
                );
                row_divider(ui);
                setting_row_inline(
                    ui,
                    t.image_open_zoom_label,
                    t.image_open_zoom_desc,
                    156.0,
                    |ui| {
                        if segmented_control(
                            ui,
                            "set_img_zoom",
                            &mut settings.image_open_zoom,
                            &[
                                (ImageOpenZoom::Fit, t.image_open_zoom_options[0]),
                                (ImageOpenZoom::ActualSize, t.image_open_zoom_options[1]),
                            ],
                        ) {
                            act.settings_changed = true;
                        }
                    },
                );
                row_divider(ui);
                setting_row_inline(
                    ui,
                    t.image_filmstrip_label,
                    t.image_filmstrip_desc,
                    48.0,
                    |ui| {
                        if toggle_switch(ui, &mut settings.show_filmstrip).changed() {
                            act.settings_changed = true;
                        }
                    },
                );
                row_divider(ui);
                setting_row_stacked(ui, t.slideshow_label, t.image_slideshow_desc, |ui| {
                    if segmented_control(
                        ui,
                        "set_img_slide",
                        &mut settings.slideshow_secs,
                        &[(2, "2s"), (3, "3s"), (5, "5s"), (10, "10s")],
                    ) {
                        act.settings_changed = true;
                    }
                });
            });
        }
        SettingsTab::Video => {
            let desc = match settings.video_enhance_mode {
                VideoEnhanceMode::Off => t.option_video_off_desc,
                VideoEnhanceMode::GpuRestore => t.video_gpu_desc,
            };
            section_card(ui, "", |ui| {
                setting_row_inline(ui, t.settings_video_heading, desc, 204.0, |ui| {
                    if segmented_control(
                        ui,
                        "set_vid_mode",
                        &mut settings.video_enhance_mode,
                        &[
                            (VideoEnhanceMode::Off, t.option_off_label),
                            (VideoEnhanceMode::GpuRestore, t.video_gpu_label),
                        ],
                    ) {
                        act.settings_changed = true;
                    }
                });

                if settings.video_enhance_mode == VideoEnhanceMode::GpuRestore {
                    row_divider(ui);
                    let pct = (settings.video_restore_strength * 100.0).round() as u32;
                    let badge = format!("{pct}%");
                    setting_row_stacked(ui, t.video_restore_strength_label, "", |ui| {
                        if studio_slider(
                            ui,
                            "set_vid_strength",
                            &mut settings.video_restore_strength,
                            0.0,
                            1.0,
                            &badge,
                        ) {
                            act.settings_changed = true;
                        }
                    });
                }
            });

            ui.add_space(12.0);
            section_card(ui, t.settings_scrub_heading, |ui| {
                setting_row_stacked(ui, t.scrub_density_label, t.scrub_density_desc, |ui| {
                    if segmented_control(
                        ui,
                        "set_sb_density",
                        &mut settings.scrub_density,
                        &[
                            (StoryboardDensity::Compact, t.scrub_densities[0]),
                            (StoryboardDensity::Standard, t.scrub_densities[1]),
                            (StoryboardDensity::Dense, t.scrub_densities[2]),
                        ],
                    ) {
                        act.settings_changed = true;
                        act.scrub_changed = true;
                    }
                });
                row_divider(ui);
                setting_row_inline(
                    ui,
                    t.scrub_live_canvas_label,
                    t.scrub_live_canvas_desc,
                    48.0,
                    |ui| {
                        if toggle_switch(ui, &mut settings.scrub_live_canvas).changed() {
                            act.settings_changed = true;
                        }
                    },
                );
                row_divider(ui);
                setting_row_inline(
                    ui,
                    t.scrub_disk_cache_label,
                    t.scrub_disk_cache_desc,
                    48.0,
                    |ui| {
                        if toggle_switch(ui, &mut settings.scrub_disk_cache).changed() {
                            act.settings_changed = true;
                            act.scrub_changed = true;
                        }
                    },
                );
                row_divider(ui);
                setting_row_stacked(ui, t.canvas_scrub_heading, t.canvas_scrub_desc, |ui| {
                    keycap(ui, "Click + Hold + Drag · Shift");
                });
            });
        }
        SettingsTab::Shortcuts => {
            section_card(ui, "", |ui| {
                let row_w = ui.available_width();
                let inner_w = (row_w - 16.0).max(160.0);
                for (i, (k, d)) in t.shortcuts.iter().enumerate() {
                    let kw = keycap_width(ui, k);
                    let desc_w = (inner_w - kw - 12.0).max(100.0);
                    let row_bg = if i % 2 == 1 {
                        p.surface_2
                    } else {
                        Color32::TRANSPARENT
                    };
                    egui::Frame::new()
                        .fill(row_bg)
                        .corner_radius(CornerRadius::same(6))
                        .inner_margin(Margin::symmetric(8, 5))
                        .show(ui, |ui| {
                            ui.set_width(inner_w);
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 12.0;
                                let left_resp = ui.vertical(|ui| {
                                    ui.set_width(desc_w);
                                    ui.add(
                                        egui::Label::new(RichText::new(*d).color(p.text_hi)).wrap(),
                                    );
                                });
                                let row_h = left_resp.response.rect.height().max(22.0);
                                ui.allocate_ui_with_layout(
                                    vec2(kw, row_h),
                                    Layout::right_to_left(Align::Center),
                                    |ui| {
                                        keycap(ui, k);
                                    },
                                );
                            });
                        });
                    ui.add_space(2.0);
                }
            });
        }
        SettingsTab::Privacy => {
            section_card(ui, t.settings_privacy_heading, |ui| {
                ui.add(
                    egui::Label::new(
                        RichText::new(t.settings_privacy_note)
                            .font(egui::FontId::proportional(12.5))
                            .color(p.text_hi),
                    )
                    .wrap(),
                );
                row_divider(ui);
                for badge in t.privacy_badges {
                    ui.horizontal_top(|ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        let (ir, _) = ui.allocate_exact_size(vec2(16.0, 16.0), Sense::hover());
                        theme::paint_icon(ui.painter(), ir, Icon::Check, p.success);
                        ui.vertical(|ui| {
                            ui.set_width(ui.available_width().max(120.0));
                            ui.add(
                                egui::Label::new(
                                    RichText::new(badge)
                                        .font(egui::FontId::proportional(12.0))
                                        .color(p.text_mid),
                                )
                                .wrap(),
                            );
                        });
                    });
                    ui.add_space(4.0);
                }
                ui.add_space(8.0);
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
                    for tag in ["fuwMediaReproducer", "OpenGL 3.3", "FFmpeg", "Media Foundation"] {
                        mono_badge(ui, tag, p.surface_2, p.text_mid);
                    }
                });
            });
        }
    }
}

pub enum DeleteConfirmOutcome {
    None,
    Confirm,
    Cancel,
}

/// Renders the Recycle Bin confirmation modal.
pub fn render_delete_modal(
    ctx: &egui::Context,
    t: &Texts,
    item: &MediaItem,
    skip_confirm: &mut bool,
) -> DeleteConfirmOutcome {
    let p = theme::palette();
    let mut out = DeleteConfirmOutcome::None;
    let m = Modal::new(Id::unique("studio_delete_modal"))
        .backdrop_color(p.backdrop)
        .frame(theme::modal_frame())
        .show(ctx, |ui| {
            ui.set_width(400.0);
            egui::Frame::new()
                .inner_margin(Margin::same(22))
                .show(ui, |ui| {
                    ui.label(
                        RichText::new(t.delete_modal_title)
                            .font(theme::font_semibold(16.0))
                            .color(p.text_hi),
                    );
                    ui.add_space(8.0);
                    ui.add(
                        egui::Label::new(
                            RichText::new(format!(
                                "{}{}{}",
                                t.delete_confirm_prefix, item.name, t.delete_confirm_suffix
                            ))
                            .color(p.text_mid),
                        )
                        .wrap(),
                    );
                    ui.add_space(14.0);
                    ui.horizontal(|ui| {
                        toggle_switch(ui, skip_confirm);
                        ui.label(RichText::new(t.skip_confirm_chk).color(p.text_mid));
                    });
                    ui.add_space(18.0);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .add(
                                egui::Button::new(
                                    RichText::new(t.delete_modal_title).color(Color32::WHITE),
                                )
                                .fill(p.danger_fill),
                            )
                            .clicked()
                        {
                            out = DeleteConfirmOutcome::Confirm;
                        }
                        if ui.button(t.cancel_btn).clicked() {
                            out = DeleteConfirmOutcome::Cancel;
                        }
                    });
                });
        });
    if m.should_close() && matches!(out, DeleteConfirmOutcome::None) {
        out = DeleteConfirmOutcome::Cancel;
    }
    out
}
