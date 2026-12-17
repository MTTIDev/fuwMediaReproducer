//! Two-pane `egui::Modal` Settings dialog and Delete confirmation modal.

use eframe::egui::{
    self, vec2, Color32, CornerRadius, CursorIcon, Id, Modal, RichText, ScrollArea, Sense,
    StrokeKind,
};

use crate::i18n::{Language, Texts};
use crate::media::MediaItem;
use crate::settings::{AppSettings, StoryboardDensity, VideoEnhanceMode};
use crate::theme::{self, Icon};
use crate::ui::widgets::{
    icon_button, keycap, section_card, segmented_control, setting_row, toggle_switch,
};
use crate::ui::SettingsTab;

#[derive(Default)]
pub struct SettingsActions {
    pub close: bool,
    pub settings_changed: bool,
    pub scrub_changed: bool,
    pub set_language: Option<Language>,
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

    let screen = ctx.viewport_rect();
    let modal_w = (screen.width() * 0.9).clamp(540.0, 760.0);
    let modal_h = (screen.height() * 0.9).clamp(380.0, 520.0);

    let m_resp = Modal::new(Id::unique("studio_settings_modal"))
        .backdrop_color(theme::BACKDROP)
        .frame(theme::modal_frame())
        .show(ctx, |ui| {
            ui.set_width(modal_w);
            ui.set_height(modal_h);

            // Header bar (48 px)
            let hdr_resp = egui::Frame::new()
                .fill(theme::SURFACE_1)
                .inner_margin(egui::Margin::symmetric(18, 10))
                .show(ui, |ui| {
                    ui.set_min_height(28.0);
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(t.settings_modal_title)
                                .font(theme::font_semibold(16.0))
                                .color(theme::TEXT_HI),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if icon_button(ui, Icon::Close, t.discard_btn, false).clicked() {
                                act.close = true;
                            }
                        });
                    });
                });
            theme::paint_bottom_hairline(
                ui.painter(),
                hdr_resp.response.rect,
                ctx.pixels_per_point(),
            );

            // Two-pane body
            let body_h = (modal_h - hdr_resp.response.rect.height()).max(200.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;

                // Left nav rail (`180 px`, `BASE`)
                egui::Frame::new()
                    .fill(theme::BASE)
                    .inner_margin(egui::Margin::same(10))
                    .show(ui, |ui| {
                        ui.set_width(180.0);
                        ui.set_height(body_h - 20.0);
                        let nav_icons = [
                            Icon::Settings,
                            Icon::Filmstrip,
                            Icon::Enhance,
                            Icon::Keyboard,
                            Icon::Shield,
                        ];
                        for (idx, item_tab) in SettingsTab::ALL.iter().enumerate() {
                            let active = *tab == *item_tab;
                            let (r, resp) =
                                ui.allocate_exact_size(vec2(ui.available_width(), 34.0), Sense::click());
                            if resp.hovered() {
                                ctx.set_cursor_icon(CursorIcon::PointingHand);
                            }
                            if resp.clicked() {
                                *tab = *item_tab;
                            }
                            if active {
                                ui.painter().rect_filled(r, CornerRadius::same(8), theme::SURFACE_3);
                                ui.painter().rect_filled(
                                    egui::Rect::from_min_size(
                                        egui::pos2(r.left() + 2.0, r.top() + 7.0),
                                        vec2(2.5, r.height() - 14.0),
                                    ),
                                    CornerRadius::same(2),
                                    theme::ACCENT,
                                );
                            } else if resp.hovered() {
                                ui.painter().rect_filled(r, CornerRadius::same(8), theme::HOVER);
                            }
                            let fg = if active { theme::TEXT_HI } else { theme::TEXT_MID };
                            let ir = egui::Rect::from_center_size(
                                egui::pos2(r.left() + 18.0, r.center().y),
                                vec2(15.0, 15.0),
                            );
                            theme::paint_icon(ui.painter(), ir, nav_icons[idx], fg);
                            ui.painter().text(
                                egui::pos2(r.left() + 34.0, r.center().y),
                                egui::Align2::LEFT_CENTER,
                                t.settings_tabs[idx],
                                theme::font_medium(12.5),
                                fg,
                            );
                        }
                    });

                // Right scrollable pane
                egui::Frame::new()
                    .fill(theme::SURFACE_1)
                    .inner_margin(egui::Margin::same(18))
                    .show(ui, |ui| {
                        ui.set_width((modal_w - 200.0).max(260.0));
                        ui.set_height(body_h - 36.0);
                        ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                            render_tab_body(ui, *tab, lang, t, settings, &mut act);
                        });
                    });
            });
        });

    if m_resp.should_close() || act.close {
        *open = false;
    }
    act
}

fn render_tab_body(
    ui: &mut egui::Ui,
    tab: SettingsTab,
    _lang: Language,
    t: &Texts,
    settings: &mut AppSettings,
    act: &mut SettingsActions,
) {
    match tab {
        SettingsTab::General => {
            section_card(ui, t.settings_language_heading, |ui| {
                setting_row(ui, t.settings_language_heading, "", |ui| {
                    let mut l = _lang;
                    if segmented_control(
                        ui,
                        "set_lang",
                        &mut l,
                        &[(Language::En, "English"), (Language::Es, "Español")],
                    ) {
                        act.set_language = Some(l);
                    }
                });
                ui.add_space(6.0);
                setting_row(ui, t.skip_delete_setting_label, "", |ui| {
                    if toggle_switch(ui, &mut settings.skip_delete_confirm).changed() {
                        act.settings_changed = true;
                    }
                });
            });
        }
        SettingsTab::PlaybackScrub => {
            section_card(ui, t.settings_scrub_heading, |ui| {
                setting_row(ui, t.scrub_density_label, t.scrub_density_desc, |ui| {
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
                ui.separator();
                setting_row(ui, t.scrub_live_canvas_label, t.scrub_live_canvas_desc, |ui| {
                    if toggle_switch(ui, &mut settings.scrub_live_canvas).changed() {
                        act.settings_changed = true;
                    }
                });
                ui.separator();
                setting_row(ui, t.scrub_disk_cache_label, t.scrub_disk_cache_desc, |ui| {
                    if toggle_switch(ui, &mut settings.scrub_disk_cache).changed() {
                        act.settings_changed = true;
                        act.scrub_changed = true;
                    }
                });
            });
        }
        SettingsTab::VideoEnhance => {
            section_card(ui, t.settings_video_heading, |ui| {
                setting_row(ui, t.settings_video_heading, "", |ui| {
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
                let desc = match settings.video_enhance_mode {
                    VideoEnhanceMode::Off => t.option_video_off_desc,
                    VideoEnhanceMode::GpuRestore => t.video_gpu_desc,
                };
                ui.label(
                    RichText::new(desc)
                        .font(egui::FontId::proportional(11.5))
                        .color(theme::TEXT_MID),
                );

                if settings.video_enhance_mode == VideoEnhanceMode::GpuRestore {
                    ui.add_space(6.0);
                    setting_row(ui, t.video_restore_strength_label, "", |ui| {
                        let mut pct = (settings.video_restore_strength * 100.0).round() as u32;
                        if ui.add(egui::Slider::new(&mut pct, 0..=100).suffix("%")).changed() {
                            settings.video_restore_strength = pct as f32 / 100.0;
                            act.settings_changed = true;
                        }
                    });
                }
            });
        }
        SettingsTab::Shortcuts => {
            section_card(ui, t.help_modal_title, |ui| {
                egui::Grid::new("studio_shortcuts_grid")
                    .num_columns(2)
                    .spacing([18.0, 8.0])
                    .show(ui, |ui| {
                        for (k, d) in t.shortcuts {
                            keycap(ui, k);
                            ui.label(RichText::new(d).color(theme::TEXT_HI));
                            ui.end_row();
                        }
                    });
            });
        }
        SettingsTab::Privacy => {
            section_card(ui, t.settings_privacy_heading, |ui| {
                ui.label(RichText::new(t.settings_privacy_note).color(theme::TEXT_HI));
                ui.add_space(10.0);
                ui.label(
                    RichText::new(
                        "fuwMediaReproducer · OpenGL 3.3 Core · Local FFmpeg · Windows Media Foundation",
                    )
                    .font(theme::font_mono(11.5))
                    .color(theme::TEXT_MID),
                );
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
    let mut out = DeleteConfirmOutcome::None;
    let m = Modal::new(Id::unique("studio_delete_modal"))
        .backdrop_color(theme::BACKDROP)
        .frame(theme::modal_frame())
        .show(ctx, |ui| {
            ui.set_width(380.0);
            egui::Frame::new()
                .inner_margin(egui::Margin::same(20))
                .show(ui, |ui| {
                    ui.label(
                        RichText::new(t.delete_modal_title)
                            .font(theme::font_semibold(16.0))
                            .color(theme::TEXT_HI),
                    );
                    ui.add_space(8.0);
                    ui.label(
                        RichText::new(format!(
                            "{}{}{}",
                            t.delete_confirm_prefix, item.name, t.delete_confirm_suffix
                        ))
                        .color(theme::TEXT_MID),
                    );
                    ui.add_space(12.0);
                    ui.horizontal(|ui| {
                        toggle_switch(ui, skip_confirm);
                        ui.label(RichText::new(t.skip_confirm_chk).color(theme::TEXT_MID));
                    });
                    ui.add_space(16.0);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .add(
                                egui::Button::new(
                                    RichText::new(t.delete_modal_title).color(Color32::WHITE),
                                )
                                .fill(theme::DANGER_FILL),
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
    let _ = StrokeKind::Inside;
    out
}
