//! Two-pane `egui::Modal` Settings dialog and Delete confirmation modal.

use eframe::egui::{
    self, vec2, Color32, CornerRadius, CursorIcon, Id, Modal, Rect, RichText, ScrollArea, Sense,
    StrokeKind,
};

use crate::ai_upscaler::{self, is_model_installed, model_spec, DownloadStatus};
use crate::i18n::{Language, Texts};
use crate::media::{format_size, MediaItem};
use crate::settings::{AiModelId, AppSettings, ReconstructMode, StoryboardDensity, UpscaleMode, VideoEnhanceMode};
use crate::theme::{self, Icon};
use crate::ui::widgets::{
    icon_button, keycap, section_card, segmented_control, setting_row, toggle_switch,
};
use crate::ui::SettingsTab;

#[derive(Default)]
pub struct SettingsActions {
    pub close: bool,
    pub settings_changed: bool,
    pub image_ai_changed: bool,
    pub video_ai_changed: bool,
    pub scrub_changed: bool,
    pub start_download: Option<AiModelId>,
    pub cancel_download: bool,
    pub delete_model: Option<AiModelId>,
    pub auto_download_if_missing: Option<AiModelId>,
    pub release_ai_vram: bool,
    pub open_models_folder: bool,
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
    dl_status: &DownloadStatus,
    ai_backend: Option<&'static str>,
    video_ai_backend: Option<&'static str>,
    video_ai_ms: Option<f32>,
    reconstruct_backend: Option<&'static str>,
) -> SettingsActions {
    let mut act = SettingsActions::default();
    if !*open {
        return act;
    }

    let screen = ctx.viewport_rect();
    let modal_w = (screen.width() * 0.9).clamp(540.0, 760.0);
    let modal_h = (screen.height() * 0.9).clamp(380.0, 540.0);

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
                            Icon::Viewer,
                            Icon::Slideshow,
                            Icon::Reconstruct,
                            Icon::Download,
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
                                    Rect::from_min_size(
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
                            let ir = Rect::from_center_size(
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
                            render_tab_body(
                                ui,
                                *tab,
                                lang,
                                t,
                                settings,
                                dl_status,
                                ai_backend,
                                video_ai_backend,
                                video_ai_ms,
                                reconstruct_backend,
                                &mut act,
                            );
                        });
                    });
            });
        });

    if m_resp.should_close() || act.close {
        *open = false;
    }
    act
}

#[allow(clippy::too_many_arguments)]
fn render_tab_body(
    ui: &mut egui::Ui,
    tab: SettingsTab,
    lang: Language,
    t: &Texts,
    settings: &mut AppSettings,
    dl_status: &DownloadStatus,
    ai_backend: Option<&'static str>,
    video_ai_backend: Option<&'static str>,
    video_ai_ms: Option<f32>,
    reconstruct_backend: Option<&'static str>,
    act: &mut SettingsActions,
) {
    match tab {
        SettingsTab::General => {
            section_card(ui, t.settings_language_heading, |ui| {
                setting_row(ui, t.settings_language_heading, "", |ui| {
                    let mut l = lang;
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
        SettingsTab::ImageEnhance => {
            section_card(ui, t.settings_upscale_heading, |ui| {
                setting_row(ui, t.settings_upscale_heading, "", |ui| {
                    if segmented_control(
                        ui,
                        "set_img_mode",
                        &mut settings.upscale_mode,
                        &[
                            (UpscaleMode::Off, t.option_off_label),
                            (UpscaleMode::GpuSmart, t.option_gpu_label),
                            (UpscaleMode::AiSuperRes, t.option_ai_label),
                        ],
                    ) {
                        act.settings_changed = true;
                        act.image_ai_changed = true;
                        if settings.upscale_mode == UpscaleMode::AiSuperRes {
                            act.auto_download_if_missing = Some(settings.ai_model);
                        }
                    }
                });
                let desc = match settings.upscale_mode {
                    UpscaleMode::Off => t.option_image_off_desc,
                    UpscaleMode::GpuSmart => t.option_gpu_desc,
                    UpscaleMode::AiSuperRes => t.option_ai_desc,
                };
                ui.label(RichText::new(desc).font(egui::FontId::proportional(11.5)).color(theme::TEXT_MID));

                if settings.upscale_mode != UpscaleMode::Off {
                    ui.add_space(6.0);
                    setting_row(ui, t.sharpness_label, "", |ui| {
                        let mut pct = (settings.gpu_sharpness * 100.0).round() as u32;
                        if ui.add(egui::Slider::new(&mut pct, 0..=100).suffix("%")).changed() {
                            settings.gpu_sharpness = pct as f32 / 100.0;
                            act.settings_changed = true;
                        }
                    });
                }

                if settings.upscale_mode == UpscaleMode::AiSuperRes {
                    ui.separator();
                    setting_row(ui, t.ai_model_label, "", |ui| {
                        egui::ComboBox::from_id_salt("set_img_model_cb")
                            .width(260.0)
                            .selected_text(t.ai_model_name(settings.ai_model))
                            .show_ui(ui, |ui| {
                                for m in AiModelId::IMAGE_MODELS {
                                    if ui
                                        .selectable_value(&mut settings.ai_model, m, t.ai_model_name(m))
                                        .changed()
                                    {
                                        act.settings_changed = true;
                                        act.image_ai_changed = true;
                                        act.auto_download_if_missing = Some(m);
                                    }
                                }
                            });
                    });
                    setting_row(ui, t.ai_threshold_label, "", |ui| {
                        let mut th = (settings.ai_zoom_threshold * 100.0).round() as u32;
                        if ui.add(egui::Slider::new(&mut th, 125..=400).suffix("%")).changed() {
                            settings.ai_zoom_threshold = th as f32 / 100.0;
                            act.settings_changed = true;
                        }
                    });
                    ui.label(
                        RichText::new(format!(
                            "{}: {}",
                            t.active_backend_label,
                            ai_backend.unwrap_or(t.backend_not_loaded)
                        ))
                        .font(theme::font_mono(11.0))
                        .color(theme::TEXT_LO),
                    );
                }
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
                            (VideoEnhanceMode::AiRealtime, t.video_ai_label),
                        ],
                    ) {
                        act.settings_changed = true;
                        act.video_ai_changed = true;
                        if settings.video_enhance_mode == VideoEnhanceMode::AiRealtime {
                            act.auto_download_if_missing = Some(settings.video_ai_model);
                        }
                    }
                });
                let desc = match settings.video_enhance_mode {
                    VideoEnhanceMode::Off => t.option_video_off_desc,
                    VideoEnhanceMode::GpuRestore => t.video_gpu_desc,
                    VideoEnhanceMode::AiRealtime => t.video_ai_desc,
                };
                ui.label(RichText::new(desc).font(egui::FontId::proportional(11.5)).color(theme::TEXT_MID));

                if settings.video_enhance_mode != VideoEnhanceMode::Off {
                    ui.add_space(6.0);
                    setting_row(ui, t.video_restore_strength_label, "", |ui| {
                        let mut pct = (settings.video_restore_strength * 100.0).round() as u32;
                        if ui.add(egui::Slider::new(&mut pct, 0..=100).suffix("%")).changed() {
                            settings.video_restore_strength = pct as f32 / 100.0;
                            act.settings_changed = true;
                        }
                    });
                }

                if settings.video_enhance_mode == VideoEnhanceMode::AiRealtime {
                    ui.separator();
                    setting_row(ui, t.video_ai_model_label, "", |ui| {
                        egui::ComboBox::from_id_salt("set_vid_model_cb")
                            .width(260.0)
                            .selected_text(t.ai_model_name(settings.video_ai_model))
                            .show_ui(ui, |ui| {
                                for m in AiModelId::VIDEO_MODELS {
                                    if ui
                                        .selectable_value(
                                            &mut settings.video_ai_model,
                                            m,
                                            t.ai_model_name(m),
                                        )
                                        .changed()
                                    {
                                        act.settings_changed = true;
                                        act.video_ai_changed = true;
                                        act.auto_download_if_missing = Some(m);
                                    }
                                }
                            });
                    });
                    let backend_str = match (video_ai_backend, video_ai_ms) {
                        (Some(b), Some(ms)) => format!("{b} ({ms:.0} ms)"),
                        (Some(b), None) => b.to_string(),
                        _ => t.backend_not_loaded.to_string(),
                    };
                    ui.label(
                        RichText::new(format!("{}: {backend_str}", t.active_backend_label))
                            .font(theme::font_mono(11.0))
                            .color(theme::TEXT_LO),
                    );
                }
            });
        }
        SettingsTab::AiReconstruct => {
            section_card(ui, t.settings_reconstruct_heading, |ui| {
                setting_row(ui, t.reconstruct_mode_label, t.reconstruct_mode_desc, |ui| {
                    if segmented_control(
                        ui,
                        "set_rec_mode",
                        &mut settings.reconstruct_mode,
                        &[
                            (ReconstructMode::Auto, t.reconstruct_modes[0]),
                            (ReconstructMode::FluxRealistic, t.reconstruct_modes[1]),
                            (ReconstructMode::Quality, t.reconstruct_modes[2]),
                            (ReconstructMode::Fast, t.reconstruct_modes[3]),
                        ],
                    ) {
                        act.settings_changed = true;
                    }
                });
                ui.separator();
                setting_row(ui, t.flux_strength_label, t.flux_strength_desc, |ui| {
                    let mut st = settings.flux_strength;
                    if ui
                        .add(egui::Slider::new(&mut st, 0.30..=0.75).step_by(0.02))
                        .changed()
                    {
                        settings.flux_strength = st;
                        act.settings_changed = true;
                    }
                });
                ui.separator();
                setting_row(ui, t.flux_4k_refine_label, t.flux_4k_refine_desc, |ui| {
                    if toggle_switch(ui, &mut settings.flux_4k_refine).changed() {
                        act.settings_changed = true;
                    }
                });
                ui.separator();
                setting_row(ui, t.reconstruct_budget_label, "", |ui| {
                    let mut b = settings.reconstruct_budget_secs;
                    if ui
                        .add(egui::Slider::new(&mut b, 2.0..=8.0).step_by(0.5).suffix(" s"))
                        .changed()
                    {
                        settings.reconstruct_budget_secs = b;
                        act.settings_changed = true;
                    }
                });
                ui.separator();
                setting_row(ui, t.reconstruct_prewarm_label, t.reconstruct_prewarm_desc, |ui| {
                    if toggle_switch(ui, &mut settings.reconstruct_prewarm).changed() {
                        act.settings_changed = true;
                    }
                });
                ui.separator();
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(format!(
                            "{}: {}",
                            t.active_backend_label,
                            reconstruct_backend.unwrap_or(t.backend_not_loaded)
                        ))
                        .font(theme::font_mono(11.0))
                        .color(theme::TEXT_MID),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button(t.release_vram_btn).clicked() {
                            act.release_ai_vram = true;
                        }
                    });
                });
                if settings.reconstruct_ms_per_tile_ultrasharp > 0.0
                    || settings.reconstruct_ms_per_tile_plksr > 0.0
                {
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new(format!(
                            "Calibrated: UltraSharp V2 {:.0} · RealPLKSR {:.0} ms/tile",
                            settings.reconstruct_ms_per_tile_ultrasharp,
                            settings.reconstruct_ms_per_tile_plksr
                        ))
                        .font(theme::font_mono(11.0))
                        .color(theme::TEXT_LO),
                    );
                }
            });
        }
        SettingsTab::Models => {
            section_card(ui, t.settings_tabs[5], |ui| {
                if let DownloadStatus::Downloading {
                    model,
                    downloaded,
                    total,
                } = dl_status
                {
                    let frac = if *total > 0 {
                        (*downloaded as f32 / *total as f32).clamp(0.0, 1.0)
                    } else {
                        0.0
                    };
                    ui.horizontal(|ui| {
                        ui.add(
                            egui::ProgressBar::new(frac)
                                .desired_width(ui.available_width() - 90.0)
                                .text(format!(
                                    "{} ({:.1}/{:.1} MB)",
                                    t.ai_model_name(*model),
                                    *downloaded as f64 / 1_048_576.0,
                                    *total as f64 / 1_048_576.0
                                )),
                        );
                        if ui.button(t.cancel_btn).clicked() {
                            act.cancel_download = true;
                        }
                    });
                    ui.add_space(8.0);
                } else if let DownloadStatus::Verifying(m) = dl_status {
                    ui.label(
                        RichText::new(format!("{} — {}", t.ai_model_name(*m), t.model_verifying))
                            .color(theme::AI_2),
                    );
                    ui.add_space(8.0);
                } else if let DownloadStatus::Error { model, message } = dl_status {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(message).color(theme::DANGER));
                        if ui.button(t.retry_download_btn).clicked() {
                            act.start_download = Some(*model);
                        }
                    });
                    ui.add_space(8.0);
                }

                for &m in &AiModelId::ALL {
                    let spec = model_spec(m);
                    let installed = is_model_installed(m);
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(t.ai_model_name(m))
                                .font(theme::font_medium(12.5))
                                .color(theme::TEXT_HI),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if installed {
                                if ui.button(t.delete_model_btn).clicked() {
                                    act.delete_model = Some(m);
                                }
                                ui.label(
                                    RichText::new(t.model_installed)
                                        .font(theme::font_mono(11.0))
                                        .color(theme::SUCCESS),
                                );
                            } else {
                                let busy_dl = !matches!(
                                    dl_status,
                                    DownloadStatus::Idle | DownloadStatus::Error { .. }
                                );
                                if ui
                                    .add_enabled(!busy_dl, egui::Button::new(t.download_btn))
                                    .clicked()
                                {
                                    act.start_download = Some(m);
                                }
                                ui.label(
                                    RichText::new(format_size(spec.expected_bytes))
                                        .font(theme::font_mono(11.0))
                                        .color(theme::TEXT_LO),
                                );
                            }
                        });
                    });
                    ui.separator();
                }

                if ai_upscaler::models_dir().is_some() && ui.button(t.open_models_folder_btn).clicked() {
                    act.open_models_folder = true;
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
                    RichText::new("fuwMediaReproducer · OpenGL 3.3 Core · Local FFmpeg · ONNX DirectML · CUDA FLUX.1-dev")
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
