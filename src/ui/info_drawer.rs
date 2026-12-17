//! Animated right-hand Details & EXIF inspector drawer (`320 px`, `SURFACE_1`).

use std::path::Path;

use chrono::{DateTime, Local};
use eframe::egui::{self, vec2, RichText, ScrollArea};

use crate::exif_info::ExifField;
use crate::gl_renderer::FilterMode;
use crate::i18n::{Language, Texts};
use crate::image_loader::LoadedImage;
use crate::media::{format_size, format_time, MediaItem};
use crate::settings::{AppSettings, VideoEnhanceMode};
use crate::theme::{self, Icon};
use crate::ui::widgets::{icon_button, middle_ellipsis, mono_badge};
use crate::video_player::VideoPlayer;

pub struct InfoDrawerActions {
    pub close: bool,
    pub copy_path: bool,
    pub show_in_explorer: bool,
    pub request_delete: bool,
}

#[allow(clippy::too_many_arguments)]
pub fn render_info_drawer(
    ui: &mut egui::Ui,
    ctx: &egui::Context,
    show_info: &mut bool,
    lang: Language,
    t: &Texts,
    current_item: Option<&MediaItem>,
    selected_idx: Option<usize>,
    total_items: usize,
    loaded_image: Option<&LoadedImage>,
    video_player: Option<&VideoPlayer>,
    filter_mode: FilterMode,
    settings: &AppSettings,
    exif_fields: &[(ExifField, String)],
    on_open_exif: impl FnOnce(&Path) -> Vec<(ExifField, String)>,
    exif_cache: &mut Option<(std::path::PathBuf, Vec<(ExifField, String)>)>,
) -> InfoDrawerActions {
    let mut act = InfoDrawerActions {
        close: false,
        copy_path: false,
        show_in_explorer: false,
        request_delete: false,
    };

    let p = theme::palette();
    let ppp = ctx.pixels_per_point();
    let expanded_before = *show_info;
    let panel_resp = egui::Panel::right("studio_info_drawer")
        .frame(theme::drawer_frame())
        .resizable(true)
        .default_size(320.0)
        .min_size(280.0)
        .max_size(420.0)
        .show_collapsible(ui, show_info, |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(t.details_heading)
                        .font(theme::font_semibold(15.0))
                        .color(p.text_hi),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if icon_button(ui, Icon::Close, t.discard_btn, false).clicked() {
                        act.close = true;
                    }
                });
            });
            ui.add_space(6.0);

            let Some(item) = current_item else {
                ui.label(RichText::new(t.no_file_selected).color(p.text_mid));
                return;
            };

            let idx_display = selected_idx.map(|i| i + 1).unwrap_or(0);
            ScrollArea::vertical().show(ui, |ui| {
                ui.label(
                    RichText::new(&item.name)
                        .font(theme::font_semibold(14.0))
                        .color(p.text_hi),
                );
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    let path_str = item.path.to_string_lossy();
                    ui.label(
                        RichText::new(middle_ellipsis(&path_str, 34))
                            .font(theme::font_mono(11.0))
                            .color(p.text_lo),
                    )
                    .on_hover_text(path_str.as_ref());
                    if icon_button(ui, Icon::Copy, t.copy_path_btn, false).clicked() {
                        act.copy_path = true;
                    }
                });

                ui.add_space(8.0);
                ui.separator();
                ui.add_space(8.0);

                let kv = |ui: &mut egui::Ui, label: &str, value: &str, mono: bool| {
                    ui.label(
                        RichText::new(label.to_uppercase())
                            .font(theme::font_semibold(10.0))
                            .color(p.text_lo),
                    );
                    if mono {
                        ui.label(
                            RichText::new(value)
                                .font(theme::font_mono(12.0))
                                .color(p.text_hi),
                        );
                    } else {
                        ui.label(RichText::new(value).color(p.text_hi));
                    }
                    ui.end_row();
                };

                egui::Grid::new("studio_info_grid")
                    .num_columns(2)
                    .min_col_width(96.0)
                    .spacing([12.0, 8.0])
                    .show(ui, |ui| {
                        kv(
                            ui,
                            t.info_position,
                            &format!("#{idx_display} {} {total_items}", t.info_of),
                            true,
                        );
                        kv(
                            ui,
                            t.info_type,
                            &format!(
                                "{} · .{}",
                                if item.is_video() {
                                    t.kind_video
                                } else {
                                    t.kind_image
                                },
                                item.ext.to_uppercase()
                            ),
                            false,
                        );
                        kv(ui, t.info_size, &format_size(item.size), true);
                        if let Some(mtime) = item.modified {
                            let dt: DateTime<Local> = mtime.into();
                            kv(
                                ui,
                                t.info_modified,
                                &dt.format("%Y-%m-%d %H:%M:%S").to_string(),
                                true,
                            );
                        }

                        if item.is_image() {
                            if let Some(img) = loaded_image {
                                let [w, h] = img.original_size;
                                kv(ui, t.info_resolution, &format!("{w} × {h} px"), true);
                                kv(
                                    ui,
                                    t.info_icc_color,
                                    if img.icc_converted {
                                        t.icc_converted
                                    } else {
                                        t.icc_direct_srgb
                                    },
                                    false,
                                );
                                let pipe = if filter_mode == FilterMode::PixelNearest {
                                    filter_mode.description(lang).to_string()
                                } else {
                                    t.info_native_gl.to_string()
                                };
                                kv(ui, t.info_gpu_scaling, &pipe, false);
                                if img.is_animated() {
                                    kv(
                                        ui,
                                        t.info_animation,
                                        &format!(
                                            "{} {} ({:.1}s)",
                                            img.frame_ids.len(),
                                            t.frames_word,
                                            img.total_duration.as_secs_f64()
                                        ),
                                        true,
                                    );
                                }
                            }
                        } else if let Some(vp) = video_player {
                            if let Some(vi) = &vp.info {
                                kv(
                                    ui,
                                    t.info_resolution,
                                    &format!("{} × {} px", vi.width, vi.height),
                                    true,
                                );
                                let [ow, oh] = vp.out_dimensions();
                                if ow > 0 && (ow != vi.width || oh != vi.height) {
                                    kv(ui, t.info_video_output, &format!("{ow} × {oh} px"), true);
                                }
                                kv(ui, t.info_duration, &format_time(vi.duration), true);
                                kv(ui, "FPS", &format!("{:.2}", vi.fps), true);
                                kv(ui, t.info_video_codec, &vi.video_codec, true);
                                kv(
                                    ui,
                                    t.info_pixel_pipeline,
                                    &format!("{} → {}", vi.pix_fmt, vi.decode_format.label()),
                                    true,
                                );
                                kv(
                                    ui,
                                    t.info_audio,
                                    vi.audio_codec.as_deref().unwrap_or(t.no_audio_track),
                                    false,
                                );
                                if let Some(br) = vi.bit_rate {
                                    kv(ui, "Bitrate", &format!("{} kbps", br / 1000), true);
                                }
                                let v_pipe = if filter_mode == FilterMode::PixelNearest {
                                    filter_mode.description(lang).to_string()
                                } else {
                                    match settings.video_enhance_mode {
                                        VideoEnhanceMode::Off => t.info_upscale_off.to_string(),
                                        VideoEnhanceMode::GpuRestore => format!(
                                            "{} ({}%)",
                                            t.video_badge_gpu,
                                            (settings.video_restore_strength * 100.0).round() as u32
                                        ),
                                    }
                                };
                                kv(ui, t.info_gpu_scaling, &v_pipe, false);
                            }
                        }
                    });

                // Video colorimetry pill chips
                if let Some(vp) = video_player {
                    if let Some(vi) = &vp.info {
                        ui.add_space(10.0);
                        ui.horizontal_wrapped(|ui| {
                            mono_badge(ui, vi.matrix.label(), p.surface_3, p.text_hi);
                            mono_badge(ui, vi.range.label(lang), p.surface_3, p.text_mid);
                            if vi.is_hdr {
                                mono_badge(
                                    ui,
                                    "HDR10→SDR",
                                    p.accent_tint,
                                    if p.is_dark { p.accent_hover } else { p.accent },
                                );
                            }
                            if vi.sar_corrected {
                                mono_badge(ui, "SAR", p.surface_3, p.text_mid);
                            }
                        });
                    }
                }

                // Collapsible EXIF section
                if item.is_image() {
                    let cached_ok = exif_cache
                        .as_ref()
                        .is_some_and(|(p, _)| p.as_path() == item.path.as_path());
                    if !cached_ok {
                        *exif_cache = Some((item.path.clone(), on_open_exif(&item.path)));
                    }
                    let fields = exif_cache
                        .as_ref()
                        .map(|(_, f)| f.as_slice())
                        .unwrap_or(exif_fields);
                    if !fields.is_empty() {
                        ui.add_space(10.0);
                        ui.separator();
                        egui::CollapsingHeader::new(
                            RichText::new(t.exif_heading)
                                .font(theme::font_semibold(12.5))
                                .color(p.text_hi),
                        )
                        .default_open(true)
                        .show(ui, |ui| {
                            egui::Grid::new("studio_exif_grid")
                                .num_columns(2)
                                .min_col_width(92.0)
                                .spacing([10.0, 6.0])
                                .show(ui, |ui| {
                                    for (k, v) in fields {
                                        ui.label(
                                            RichText::new(k.label(lang).to_uppercase())
                                                .font(theme::font_semibold(10.0))
                                                .color(p.text_lo),
                                        );
                                        ui.label(RichText::new(v).color(p.text_hi));
                                        ui.end_row();
                                    }
                                });
                        });
                    }
                }

                ui.add_space(14.0);
                ui.separator();
                ui.add_space(10.0);
                ui.horizontal_wrapped(|ui| {
                    if ui.button(t.copy_path_btn).clicked() {
                        act.copy_path = true;
                    }
                    if ui.button(t.open_explorer_btn).clicked() {
                        act.show_in_explorer = true;
                    }
                    if ui
                        .button(RichText::new(t.trash_btn).color(p.danger))
                        .clicked()
                    {
                        act.request_delete = true;
                    }
                });
            });
        });

    if let Some(pr) = panel_resp {
        if expanded_before {
            theme::paint_left_hairline(ui.painter(), pr.response.rect, ppp);
        }
    }
    let _ = vec2(0.0, 0.0);
    act
}
