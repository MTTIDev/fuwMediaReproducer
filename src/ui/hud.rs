//! Floating cinema video HUD, image zoom toolbar, AI reconstruct overlays & F12 perf HUD.

use std::time::Duration;

use eframe::egui::{
    self, pos2, vec2, Align2, Color32, CornerRadius, CursorIcon, Id, Order, Popup,
    PopupCloseBehavior, Rect, RichText, Sense, Stroke,
};

use crate::ffmpeg;
use crate::gl_renderer::FilterMode;
use crate::i18n::{Language, Texts};
use crate::media::format_time;
use crate::reconstruct::{ReconstructPlan, ReconstructProgress, ReconstructResult};
use crate::scrub_preview::{PreviewFrame, ScrubStats};
use crate::settings::{AiModelId, AppSettings, ReconstructMode, UpscaleMode, VideoEnhanceMode};
use crate::theme::{self, Icon};
use crate::ui::seek_bar::{self, PreviewCardAnimState};
use crate::ui::widgets::{
    icon_button, icon_button_colored, paint_ai_gradient_bar, paint_progress_ring, segmented_control,
};
use crate::video_player::SPEEDS;
use crate::viewport::ZoomMode;

pub struct HudState<'a> {
    pub lang: Language,
    pub t: &'a Texts,
    pub canvas_rect: Rect,
    pub alpha: f32,
    pub playing: bool,
    pub pos_secs: f64,
    pub duration: f64,
    pub video_dims: [u32; 2],
    pub storyboard_frac: f32,
    pub scrub_stats: &'a ScrubStats,
    pub preview_card_anim: &'a mut PreviewCardAnimState,
    pub scrub_pos: &'a mut Option<f64>,
    pub scrub_hover_t: &'a mut Option<f64>,
    pub latest_preview: Option<&'a PreviewFrame>,
    pub show_remaining: &'a mut bool,
    pub speed: f32,
    pub muted: bool,
    pub volume: f32,
    pub looping: bool,
    pub fullscreen: bool,
    pub settings: &'a mut AppSettings,
    pub filter_mode: &'a mut FilterMode,
    pub video_ai_backend: Option<&'static str>,
    pub video_ai_ms: Option<f32>,
    pub video_ai_installed: bool,
    pub downloading_any: bool,
    pub reconstruct_busy: bool,
    pub reconstruct_progress: Option<&'a ReconstructProgress>,
    pub reconstruct_plan: &'a ReconstructPlan,
    pub reconstruct_models_ready: bool,
    pub has_compare: bool,
    pub compare_active: bool,
}

#[derive(Default)]
pub struct HudActions {
    pub interact_active: bool,
    pub toggle_play: bool,
    pub scrub_started: bool,
    pub scrub_dragged_to: Option<f64>,
    pub scrub_committed_to: Option<f64>,
    pub preview_requested_at: Option<(f64, f32)>,
    pub skip_delta: Option<f64>,
    pub step_back: bool,
    pub step_fwd: bool,
    pub set_speed: Option<f32>,
    pub toggle_mute: bool,
    pub set_volume: Option<f32>,
    pub toggle_loop: bool,
    pub toggle_fullscreen: bool,
    pub settings_changed: bool,
    pub video_enhance_changed: bool,
    pub download_video_model: bool,
    pub start_reconstruct: bool,
    pub cancel_reconstruct: bool,
    pub download_reconstruct_models: Option<Vec<AiModelId>>,
    pub toggle_compare: bool,
    pub zoom_delta: Option<f32>,
    pub zoom_fit: bool,
    pub zoom_1_to_1: bool,
    pub rotate_delta: i8,
    pub toggle_filter_mode: bool,
    pub save_frame_png: bool,
}

pub fn render_video_hud(
    ctx: &egui::Context,
    state: &mut HudState<'_>,
) -> HudActions {
    let mut act = HudActions::default();
    if state.alpha <= 0.01 && state.scrub_pos.is_none() {
        return act;
    }

    let t = state.t;
    let hud_w = (state.canvas_rect.width() - 48.0).clamp(360.0, 960.0);
    let compact = hud_w < 560.0;
    let hud_h = 78.0;
    let anchor_pos = pos2(
        state.canvas_rect.center().x - hud_w * 0.5,
        (state.canvas_rect.bottom() - 20.0 - hud_h).max(state.canvas_rect.top() + 12.0),
    );

    let mut hovered_track_rect: Option<Rect> = None;
    let mut card_t: Option<f64> = None;
    let effective_alpha = if state.scrub_pos.is_some() {
        1.0
    } else {
        state.alpha
    };

    let area_resp = egui::Area::new(Id::unique("studio_video_hud"))
        .order(Order::Middle)
        .fixed_pos(anchor_pos)
        .show(ctx, |ui| {
            ui.set_width(hud_w);
            ui.multiply_opacity(effective_alpha);

            theme::glass_frame(theme::R_HUD).show(ui, |ui| {
                // Row 1: Elapsed · Seek bar · Total / Remaining
                let dur = state.duration.max(0.01);
                let pos_now = state.scrub_pos.unwrap_or(state.pos_secs).clamp(0.0, dur);

                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 10.0;

                    ui.label(
                        RichText::new(format_time(pos_now))
                            .font(theme::font_mono(12.0))
                            .color(theme::TEXT_HI),
                    );

                    // Reserve space for trailing duration label
                    let rem_str = if *state.show_remaining {
                        format!("-{}", format_time((dur - pos_now).max(0.0)))
                    } else {
                        format_time(state.duration)
                    };
                    let dur_w = 70.0;
                    let seek_w = (ui.available_width() - dur_w - 10.0).max(80.0);
                    let seek_out = ui
                        .allocate_ui(vec2(seek_w, 22.0), |ui| {
                            seek_bar::show_seek_bar(ui, pos_now, dur, state.storyboard_frac)
                        })
                        .inner;

                    if seek_out.drag_started {
                        act.scrub_started = true;
                        act.interact_active = true;
                    }
                    if let Some(dt) = seek_out.dragging_t {
                        *state.scrub_pos = Some(dt);
                        act.scrub_dragged_to = Some(dt);
                        act.interact_active = true;
                    }
                    if let Some(rt) = seek_out.released_t {
                        *state.scrub_pos = None;
                        act.scrub_committed_to = Some(rt);
                        act.interact_active = true;
                    } else if let Some(ct) = seek_out.clicked_t {
                        *state.scrub_pos = None;
                        act.scrub_committed_to = Some(ct);
                        act.interact_active = true;
                    }

                    let preview_target = seek_out.dragging_t.or(seek_out.hover_t);
                    *state.scrub_hover_t = preview_target;
                    if let Some(pt) = preview_target {
                        hovered_track_rect = Some(seek_out.track_rect);
                        card_t = Some(pt);
                        act.preview_requested_at = Some((pt, seek_out.track_rect.width()));
                        act.interact_active = true;
                    }

                    let dur_resp = ui.add_sized(
                        vec2(dur_w, 20.0),
                        egui::Button::new(
                            RichText::new(rem_str)
                                .font(theme::font_mono(12.0))
                                .color(theme::TEXT_MID),
                        )
                        .frame(false),
                    );
                    if dur_resp.hovered() {
                        ctx.set_cursor_icon(CursorIcon::PointingHand);
                    }
                    if dur_resp.clicked() {
                        *state.show_remaining = !*state.show_remaining;
                    }
                });

                ui.add_space(4.0);

                // Row 2: Transport controls
                ui.horizontal(|ui| {
                    ui.set_min_height(36.0);
                    ui.spacing_mut().item_spacing.x = 4.0;

                    // Play / Pause animated circular morph
                    let (play_r, play_resp) = ui.allocate_exact_size(vec2(36.0, 36.0), Sense::click());
                    if play_resp.hovered() {
                        ctx.set_cursor_icon(CursorIcon::PointingHand);
                    }
                    let play_bg = if play_resp.is_pointer_button_down_on() {
                        theme::ACCENT_PRESSED
                    } else if play_resp.hovered() {
                        theme::HOVER
                    } else {
                        Color32::from_white_alpha(18)
                    };
                    ui.painter().circle_filled(play_r.center(), 17.0, play_bg);
                    let morph_t = ctx.animate_bool_with_time(play_resp.id, state.playing, 0.12);
                    theme::paint_play_pause_morph(
                        ui.painter(),
                        play_r.shrink(8.0),
                        morph_t,
                        theme::TEXT_HI,
                    );
                    if play_resp.on_hover_text(t.play_pause_tip).clicked() {
                        act.toggle_play = true;
                    }

                    if !compact {
                        if icon_button(ui, Icon::FramePrev, t.prev_frame_tip, false).clicked() {
                            act.step_back = true;
                        }
                        if icon_button(ui, Icon::FrameNext, t.next_frame_tip, false).clicked() {
                            act.step_fwd = true;
                        }
                        if icon_button(ui, Icon::Rewind, t.seek_back_tip, false).clicked() {
                            act.skip_delta = Some(-5.0);
                        }
                        if icon_button(ui, Icon::Forward, t.seek_fwd_tip, false).clicked() {
                            act.skip_delta = Some(5.0);
                        }
                    }

                    // Right-aligned utility & AI controls (drawn cleanly right-to-left)
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;

                        // Fullscreen
                        let fs_icon = if state.fullscreen {
                            Icon::ExitFullscreen
                        } else {
                            Icon::Fullscreen
                        };
                        if icon_button(ui, fs_icon, t.fullscreen_tip, state.fullscreen).clicked() {
                            act.toggle_fullscreen = true;
                        }

                        // Overflow `⋯`
                        let more_resp = icon_button(ui, Icon::More, t.more_tip, false);
                        Popup::menu(&more_resp)
                            .close_behavior(PopupCloseBehavior::CloseOnClick)
                            .frame(theme::popover_frame())
                            .show(|ui| {
                                ui.set_min_width(195.0);
                                if compact {
                                    if ui.button(t.prev_frame_tip).clicked() {
                                        act.step_back = true;
                                    }
                                    if ui.button(t.next_frame_tip).clicked() {
                                        act.step_fwd = true;
                                    }
                                    if ui.button(t.seek_back_tip).clicked() {
                                        act.skip_delta = Some(-5.0);
                                    }
                                    if ui.button(t.seek_fwd_tip).clicked() {
                                        act.skip_delta = Some(5.0);
                                    }
                                    ui.separator();
                                }
                                if ui.button(t.zoom_in_tip).clicked() {
                                    act.zoom_delta = Some(1.25);
                                }
                                if ui.button(t.zoom_out_tip).clicked() {
                                    act.zoom_delta = Some(0.8);
                                }
                                if ui.button(t.fit_tip).clicked() {
                                    act.zoom_fit = true;
                                }
                                if ui.button(t.actual_size_tip).clicked() {
                                    act.zoom_1_to_1 = true;
                                }
                                if ui.button(t.rot_cw_tip).clicked() {
                                    act.rotate_delta = 1;
                                }
                                if ui.button(t.rot_ccw_tip).clicked() {
                                    act.rotate_delta = -1;
                                }
                                if ui
                                    .button(format!(
                                        "{} (N)",
                                        state.filter_mode.description(state.lang)
                                    ))
                                    .clicked()
                                {
                                    act.toggle_filter_mode = true;
                                }
                                ui.separator();
                                if ui.button(t.save_frame_png).clicked() {
                                    act.save_frame_png = true;
                                }
                            });

                        // Compare toggle (shown only when a cached reconstruction exists)
                        if state.has_compare
                            && icon_button_colored(
                                ui,
                                Icon::Compare,
                                t.compare_tip,
                                state.compare_active,
                                theme::AI_2,
                                vec2(32.0, 32.0),
                                18.0,
                            )
                            .clicked()
                        {
                            act.toggle_compare = true;
                        }

                        // Paused-Frame AI Reconstruct wand button
                        let rec_tip = if state.playing {
                            t.reconstruct_pause_first.to_string()
                        } else if let Some(prog) = state.reconstruct_progress.as_ref() {
                            if prog.stage.is_empty() {
                                format!(
                                    "{} · {}/{} · ~{:.0} s",
                                    t.reconstruct_running_prefix,
                                    prog.done,
                                    prog.total,
                                    prog.eta_secs
                                )
                            } else {
                                format!(
                                    "{} · {} · {}/{} · ~{:.0} s",
                                    t.reconstruct_running_prefix,
                                    prog.stage,
                                    prog.done,
                                    prog.total,
                                    prog.eta_secs
                                )
                            }
                        } else if state.reconstruct_plan.est_secs >= 10.0 {
                            format!(
                                "{} · ~{:.0} s ({})",
                                t.reconstruct_tip_prefix,
                                state.reconstruct_plan.est_secs,
                                state.reconstruct_plan.tier_tag()
                            )
                        } else {
                            format!(
                                "{} · ~{:.1} s ({})",
                                t.reconstruct_tip_prefix,
                                state.reconstruct_plan.est_secs,
                                state.reconstruct_plan.tier_tag()
                            )
                        };

                        let (rec_rect, rec_resp) =
                            ui.allocate_exact_size(vec2(32.0, 32.0), Sense::click());
                        let rec_enabled = !state.playing;
                        if rec_enabled && rec_resp.hovered() {
                            ctx.set_cursor_icon(CursorIcon::PointingHand);
                        }
                        if state.reconstruct_busy {
                            ui.painter()
                                .rect_filled(rec_rect, CornerRadius::same(8), theme::AI_TINT);
                            let frac = state
                                .reconstruct_progress
                                .map(|p| p.done as f32 / p.total.max(1) as f32)
                                .unwrap_or(0.08);
                            paint_progress_ring(ui.painter(), rec_rect.center(), 13.5, frac, 2.0);
                            theme::paint_icon(
                                ui.painter(),
                                Rect::from_center_size(rec_rect.center(), vec2(15.0, 15.0)),
                                Icon::Reconstruct,
                                theme::AI_2,
                            );
                        } else {
                            let bg = if state.compare_active {
                                theme::AI_TINT
                            } else if rec_enabled && rec_resp.hovered() {
                                theme::HOVER
                            } else {
                                Color32::TRANSPARENT
                            };
                            let fg = if !rec_enabled {
                                theme::TEXT_DISABLED
                            } else if state.compare_active || rec_resp.hovered() {
                                theme::AI_2
                            } else {
                                theme::AI
                            };
                            if bg != Color32::TRANSPARENT {
                                ui.painter().rect_filled(rec_rect, CornerRadius::same(8), bg);
                            }
                            theme::paint_icon(
                                ui.painter(),
                                Rect::from_center_size(rec_rect.center(), vec2(18.0, 18.0)),
                                Icon::Reconstruct,
                                fg,
                            );
                        }
                        let rec_resp = rec_resp.on_hover_text(rec_tip);
                        if state.reconstruct_models_ready {
                            if rec_resp.clicked() && rec_enabled {
                                if state.reconstruct_busy {
                                    act.cancel_reconstruct = true;
                                } else {
                                    act.start_reconstruct = true;
                                }
                            }
                        } else if rec_enabled {
                            // Inline download popover when DAT2 / RealPLKSR not downloaded yet.
                            Popup::from_toggle_button_response(&rec_resp)
                                .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
                                .frame(theme::popover_frame())
                                .show(|ui| {
                                    ui.set_min_width(270.0);
                                    ui.label(
                                        RichText::new(t.reconstruct_download_title)
                                            .font(theme::font_semibold(13.0))
                                            .color(theme::TEXT_HI),
                                    );
                                    ui.add_space(4.0);
                                    ui.label(
                                        RichText::new(t.reconstruct_download_desc)
                                            .font(egui::FontId::proportional(11.5))
                                            .color(theme::TEXT_MID),
                                    );
                                    ui.add_space(8.0);
                                    if state.downloading_any {
                                        ui.label(
                                            RichText::new(t.ai_badge_downloading).color(theme::AI_2),
                                        );
                                    } else {
                                        if ui
                                            .add(
                                                egui::Button::new(
                                                    RichText::new("FLUX.1-dev Img2Img · ~21.6 GB")
                                                        .color(Color32::WHITE),
                                                )
                                                .fill(theme::AI),
                                            )
                                            .clicked()
                                        {
                                            act.download_reconstruct_models =
                                                Some(vec![AiModelId::FluxImg2Img]);
                                            ui.close();
                                        }
                                        ui.add_space(4.0);
                                        if ui
                                            .add(
                                                egui::Button::new(
                                                    RichText::new(t.download_both_btn)
                                                        .color(Color32::WHITE),
                                                )
                                                .fill(theme::ACCENT),
                                            )
                                            .clicked()
                                        {
                                            act.download_reconstruct_models = Some(vec![
                                                AiModelId::NomosWebPhotoPlksr4x,
                                                AiModelId::UltraSharpV2_4x,
                                            ]);
                                            ui.close();
                                        }
                                        ui.add_space(4.0);
                                        ui.horizontal(|ui| {
                                            if ui.button("UltraSharp V2 · 51.8 MB").clicked() {
                                                act.download_reconstruct_models =
                                                    Some(vec![AiModelId::UltraSharpV2_4x]);
                                                ui.close();
                                            }
                                            if ui.button("RealPLKSR · 29.9 MB").clicked() {
                                                act.download_reconstruct_models =
                                                    Some(vec![AiModelId::NomosWebPhotoPlksr4x]);
                                                ui.close();
                                            }
                                        });
                                    }
                                });
                        }

                        // Real-time Enhance popover (replaces old floating top-left badge)
                        let enh_active = state.settings.video_enhance_mode != VideoEnhanceMode::Off;
                        let enh_resp = icon_button_colored(
                            ui,
                            Icon::Enhance,
                            t.video_enhance_tip,
                            enh_active,
                            theme::AI,
                            vec2(32.0, 32.0),
                            18.0,
                        );
                        if enh_active {
                            ui.painter().circle_filled(
                                pos2(enh_resp.rect.right() - 5.0, enh_resp.rect.top() + 5.0),
                                3.0,
                                theme::AI_2,
                            );
                        }
                        Popup::from_toggle_button_response(&enh_resp)
                            .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
                            .frame(theme::popover_frame())
                            .show(|ui| {
                                ui.set_min_width(250.0);
                                ui.label(
                                    RichText::new(t.settings_video_heading)
                                        .font(theme::font_semibold(13.0))
                                        .color(theme::TEXT_HI),
                                );
                                ui.add_space(6.0);
                                if segmented_control(
                                    ui,
                                    "hud_vid_enh",
                                    &mut state.settings.video_enhance_mode,
                                    &[
                                        (VideoEnhanceMode::Off, t.enhance_off_btn),
                                        (VideoEnhanceMode::GpuRestore, t.enhance_gpu_btn),
                                        (VideoEnhanceMode::AiRealtime, t.enhance_ai_btn),
                                    ],
                                ) {
                                    act.settings_changed = true;
                                    act.video_enhance_changed = true;
                                }
                                if state.settings.video_enhance_mode != VideoEnhanceMode::Off {
                                    ui.add_space(8.0);
                                    ui.horizontal(|ui| {
                                        ui.label(
                                            RichText::new(t.video_restore_strength_label)
                                                .color(theme::TEXT_MID),
                                        );
                                        let mut pct = (state.settings.video_restore_strength * 100.0)
                                            .round()
                                            as u32;
                                        if ui
                                            .add(egui::Slider::new(&mut pct, 0..=100).suffix("%"))
                                            .changed()
                                        {
                                            state.settings.video_restore_strength =
                                                pct as f32 / 100.0;
                                            act.settings_changed = true;
                                        }
                                    });
                                }
                                if state.settings.video_enhance_mode == VideoEnhanceMode::AiRealtime {
                                    ui.add_space(6.0);
                                    if !state.video_ai_installed {
                                        if state.downloading_any {
                                            ui.label(
                                                RichText::new(t.ai_badge_downloading)
                                                    .color(theme::AI_2),
                                            );
                                        } else if ui.button(t.download_btn).clicked() {
                                            act.download_video_model = true;
                                        }
                                    } else {
                                        let chip_txt = match (state.video_ai_backend, state.video_ai_ms) {
                                            (Some(b), Some(ms)) => format!("{b} · {ms:.0} ms"),
                                            (Some(b), None) => b.to_string(),
                                            _ => t.backend_not_loaded.to_string(),
                                        };
                                        ui.label(
                                            RichText::new(chip_txt)
                                                .font(theme::font_mono(11.0))
                                                .color(theme::AI_2),
                                        );
                                    }
                                }
                            });

                        // Loop toggle
                        if icon_button(ui, Icon::Loop, t.loop_tip, state.looping).clicked() {
                            act.toggle_loop = true;
                        }

                        // Speed chip + popover
                        let spd_str = if (state.speed - 1.0).abs() < 0.05 {
                            "1×".to_string()
                        } else {
                            format!("{}×", state.speed)
                        };
                        let spd_resp = ui
                            .add(
                                egui::Button::new(
                                    RichText::new(spd_str)
                                        .font(theme::font_mono(12.0))
                                        .color(theme::TEXT_HI),
                                )
                                .fill(Color32::TRANSPARENT)
                                .stroke(Stroke::NONE)
                                .corner_radius(CornerRadius::same(theme::R_CTRL)),
                            )
                            .on_hover_text(t.speed_tip);
                        if spd_resp.hovered() {
                            ctx.set_cursor_icon(CursorIcon::PointingHand);
                        }
                        Popup::from_toggle_button_response(&spd_resp)
                            .close_behavior(PopupCloseBehavior::CloseOnClick)
                            .frame(theme::popover_frame())
                            .show(|ui| {
                                for s in SPEEDS {
                                    let active = (s - state.speed).abs() < 0.02;
                                    if ui
                                        .selectable_label(
                                            active,
                                            RichText::new(format!("{s}×")).font(theme::font_mono(12.0)),
                                        )
                                        .clicked()
                                    {
                                        act.set_speed = Some(s);
                                    }
                                }
                            });

                        // Hover-expanding Volume control (speaker icon + 0 -> 88 px slider)
                        let vol_id = Id::unique("hud_vol_expand");
                        let prev_hover: bool =
                            ctx.data(|d| d.get_temp(vol_id)).unwrap_or(false);
                        let exp_t = ctx.animate_bool_with_time(vol_id, prev_hover, 0.14);
                        let slider_w = (88.0 * exp_t).round();

                        let mut local_hovered = false;
                        if slider_w >= 4.0 {
                            let mut v = if state.muted { 0.0 } else { state.volume };
                            let sr = ui
                                .allocate_ui(vec2(slider_w, 28.0), |ui| {
                                    ui.spacing_mut().slider_width = slider_w;
                                    ui.add(egui::Slider::new(&mut v, 0.0..=1.0).show_value(false))
                                })
                                .inner;
                            if sr.hovered() || sr.dragged() {
                                local_hovered = true;
                            }
                            if sr.changed() {
                                act.set_volume = Some(v);
                            }
                        }

                        let vol_icon = if state.muted || state.volume <= 0.01 {
                            Icon::VolumeMute
                        } else if state.volume < 0.35 {
                            Icon::VolumeLow
                        } else if state.volume < 0.72 {
                            Icon::VolumeMid
                        } else {
                            Icon::VolumeHigh
                        };
                        let mresp = icon_button(ui, vol_icon, t.mute_tip, state.muted);
                        if mresp.hovered() {
                            local_hovered = true;
                        }
                        if mresp.clicked() {
                            act.toggle_mute = true;
                        }
                        ctx.data_mut(|d| d.insert_temp(vol_id, local_hovered));
                    });
                });
            });
        });

    if area_resp.response.hovered() || Popup::is_any_open(ctx) {
        act.interact_active = true;
    }

    // Floating Scrub Preview Card above seek bar
    if let (Some(tr), Some(pt)) = (hovered_track_rect, card_t) {
        seek_bar::render_scrub_preview_card(
            ctx,
            state.preview_card_anim,
            state.canvas_rect,
            tr,
            pt,
            state.duration,
            state.video_dims,
            state.latest_preview,
            state.scrub_stats.unindexed,
            state.scrub_stats.hdr_fallback,
            t,
        );
    } else {
        state.preview_card_anim.reset();
    }

    act
}

/// Bottom-right floating glass toolbar for image viewing (`– 100% + ▾`).
#[allow(clippy::too_many_arguments)]
pub fn render_image_toolbar(
    ctx: &egui::Context,
    canvas_rect: Rect,
    alpha: f32,
    t: &Texts,
    lang: Language,
    zoom_mode: ZoomMode,
    phys_scale: f32,
    filter_mode: &mut FilterMode,
    settings: &mut AppSettings,
) -> HudActions {
    let mut act = HudActions::default();
    if alpha <= 0.01 {
        return act;
    }

    let anchor_pos = pos2(canvas_rect.right() - 18.0, canvas_rect.bottom() - 18.0);
    let area_resp = egui::Area::new(Id::unique("studio_image_toolbar"))
        .order(Order::Middle)
        .anchor(Align2::RIGHT_BOTTOM, vec2(anchor_pos.x - ctx.viewport_rect().right(), anchor_pos.y - ctx.viewport_rect().bottom()))
        .show(ctx, |ui| {
            ui.multiply_opacity(alpha);
            theme::glass_frame(theme::R_HUD).show(ui, |ui| {
                ui.set_min_height(28.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    if icon_button(ui, Icon::ZoomOut, t.zoom_out_tip, false).clicked() {
                        act.zoom_delta = Some(0.8);
                    }
                    let z_label = match zoom_mode {
                        ZoomMode::Fit => t.fit_btn.to_string(),
                        ZoomMode::Custom(_) => format!("{}%", (phys_scale * 100.0).round() as i32),
                    };
                    let fit_resp = ui
                        .add(
                            egui::Button::new(
                                RichText::new(z_label)
                                    .font(theme::font_mono(12.0))
                                    .color(theme::TEXT_HI),
                            )
                            .fill(Color32::TRANSPARENT)
                            .stroke(Stroke::NONE),
                        )
                        .on_hover_text(t.fit_tip);
                    if fit_resp.clicked() {
                        act.zoom_fit = true;
                    }
                    if icon_button(ui, Icon::ZoomIn, t.zoom_in_tip, false).clicked() {
                        act.zoom_delta = Some(1.25);
                    }

                    let chev_resp = icon_button(ui, Icon::ChevronDown, t.more_tip, false);
                    Popup::from_toggle_button_response(&chev_resp)
                        .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
                        .frame(theme::popover_frame())
                        .show(|ui| {
                            ui.set_min_width(240.0);
                            ui.horizontal(|ui| {
                                if icon_button(ui, Icon::ZoomFit, t.fit_tip, false).clicked() {
                                    act.zoom_fit = true;
                                }
                                if icon_button(ui, Icon::ZoomOneToOne, t.actual_size_tip, false).clicked() {
                                    act.zoom_1_to_1 = true;
                                }
                                if icon_button(ui, Icon::RotateCcw, t.rot_ccw_tip, false).clicked() {
                                    act.rotate_delta = -1;
                                }
                                if icon_button(ui, Icon::RotateCw, t.rot_cw_tip, false).clicked() {
                                    act.rotate_delta = 1;
                                }
                            });
                            ui.separator();
                            if ui
                                .selectable_label(
                                    *filter_mode == FilterMode::SharpLanczos,
                                    FilterMode::SharpLanczos.description(lang),
                                )
                                .clicked()
                            {
                                *filter_mode = FilterMode::SharpLanczos;
                                act.toggle_filter_mode = true;
                            }
                            if ui
                                .selectable_label(
                                    *filter_mode == FilterMode::PixelNearest,
                                    FilterMode::PixelNearest.description(lang),
                                )
                                .clicked()
                            {
                                *filter_mode = FilterMode::PixelNearest;
                                act.toggle_filter_mode = true;
                            }
                            ui.separator();
                            ui.label(
                                RichText::new(t.settings_upscale_heading)
                                    .font(theme::font_semibold(12.0))
                                    .color(theme::TEXT_MID),
                            );
                            ui.add_space(4.0);
                            if segmented_control(
                                ui,
                                "img_tb_enh",
                                &mut settings.upscale_mode,
                                &[
                                    (UpscaleMode::Off, t.option_off_label),
                                    (UpscaleMode::GpuSmart, t.enhance_gpu_btn),
                                    (UpscaleMode::AiSuperRes, t.enhance_ai_btn),
                                ],
                            ) {
                                act.settings_changed = true;
                            }
                        });
                });
            });
        });

    if area_resp.response.hovered() || Popup::is_any_open(ctx) {
        act.interact_active = true;
    }
    act
}

/// Top 2 px gradient bar + bottom-left glass chip while a paused-frame reconstruction runs.
pub fn render_reconstruct_progress_overlay(
    ctx: &egui::Context,
    canvas_rect: Rect,
    t: &Texts,
    prog: Option<&ReconstructProgress>,
    hud_visible: bool,
) -> bool {
    let mut cancel = false;
    let frac = prog
        .map(|p| p.done as f32 / p.total.max(1) as f32)
        .unwrap_or(0.05);
    let top_bar = Rect::from_min_max(canvas_rect.min, pos2(canvas_rect.right(), canvas_rect.top() + 2.5));
    let fg = ctx.layer_painter(egui::LayerId::new(Order::Middle, Id::unique("rec_top_bar")));
    paint_ai_gradient_bar(&fg, top_bar, frac);

    let chip_pos = pos2(
        canvas_rect.left() + 16.0,
        canvas_rect.bottom() - if hud_visible { 114.0 } else { 20.0 } - 32.0,
    );
    let status = match prog {
        Some(p) => format!(
            "{} · {} · {}/{} · ~{:.0} s",
            t.reconstruct_running_prefix, p.stage, p.done, p.total, p.eta_secs
        ),
        None => format!("{}…", t.reconstruct_running_prefix),
    };
    egui::Area::new(Id::unique("reconstruct_progress_chip"))
        .order(Order::Middle)
        .fixed_pos(chip_pos)
        .show(ctx, |ui| {
            theme::glass_frame(16).show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(status)
                            .font(theme::font_mono(11.5))
                            .color(theme::AI_2),
                    );
                    if icon_button(ui, Icon::Close, t.cancel_btn, false).clicked() {
                        cancel = true;
                    }
                });
            });
        });

    ctx.request_repaint_after(Duration::from_millis(33));
    cancel
}

#[derive(Default)]
pub struct CompareOverlayActions {
    pub toggle_wipe: bool,
    pub save_png: bool,
    pub discard: bool,
    pub set_reconstruct_mode: Option<ReconstructMode>,
}

/// Interactive split-wipe handle, top corner chips & action pill during AI Compare mode.
#[allow(clippy::too_many_arguments)]
pub fn render_compare_overlay(
    ctx: &egui::Context,
    canvas_rect: Rect,
    t: &Texts,
    res: &ReconstructResult,
    wipe_mode: bool,
    wipe_frac: &mut f32,
    hold_original: bool,
    hud_visible: bool,
) -> CompareOverlayActions {
    let mut act = CompareOverlayActions::default();

    // Top-left & top-right glass status pills
    if !hold_original && wipe_mode {
        egui::Area::new(Id::unique("cmp_chip_orig"))
            .order(Order::Middle)
            .interactable(false)
            .fixed_pos(pos2(canvas_rect.left() + 14.0, canvas_rect.top() + 12.0))
            .show(ctx, |ui| {
                theme::glass_frame(12).show(ui, |ui| {
                    ui.label(
                        RichText::new(t.compare_original_chip)
                            .font(theme::font_medium(11.5))
                            .color(theme::TEXT_HI),
                    );
                });
            });
    }
    let model_tag = match res.model {
        AiModelId::FluxImg2Img => "FLUX.1",
        AiModelId::RealWebPhotoDat2_4x => "DAT2",
        AiModelId::NomosWebPhotoPlksr4x => "RealPLKSR",
        AiModelId::UltraSharpV2_4x => "UltraSharp V2",
        _ => "AI",
    };
    let right_txt = if hold_original {
        t.compare_original_chip.to_string()
    } else {
        format!(
            "{} {}× · {model_tag} · {:.1} s",
            t.compare_reconstructed_prefix, res.scale, res.elapsed_secs
        )
    };
    egui::Area::new(Id::unique("cmp_chip_rec"))
        .order(Order::Middle)
        .interactable(false)
        .fixed_pos(pos2((canvas_rect.right() - 250.0).max(canvas_rect.left() + 14.0), canvas_rect.top() + 12.0))
        .show(ctx, |ui| {
            theme::glass_frame(12).show(ui, |ui| {
                ui.label(
                    RichText::new(right_txt)
                        .font(theme::font_mono(11.5))
                        .color(if hold_original { theme::TEXT_HI } else { theme::AI_2 }),
                );
            });
        });

    // Draggable vertical split divider & circular glass handle
    if wipe_mode && !hold_original {
        let wipe_x = canvas_rect.left() + canvas_rect.width() * (*wipe_frac).clamp(0.02, 0.98);
        let painter = ctx.layer_painter(egui::LayerId::new(Order::Middle, Id::unique("cmp_divider")));
        let x_snap = theme::snap_center(wipe_x, ctx.pixels_per_point());
        painter.line_segment(
            [pos2(x_snap, canvas_rect.top()), pos2(x_snap, canvas_rect.bottom())],
            Stroke::new(2.0, Color32::from_white_alpha(230)),
        );

        let handle_c = pos2(x_snap, canvas_rect.center().y);
        let handle_rect = Rect::from_center_size(handle_c, vec2(28.0, 28.0));
        egui::Area::new(Id::unique("cmp_handle_area"))
            .order(Order::Foreground)
            .fixed_pos(handle_rect.min)
            .show(ctx, |ui| {
                let (r, resp) = ui.allocate_exact_size(vec2(28.0, 28.0), Sense::click_and_drag());
                if resp.hovered() || resp.dragged() {
                    ctx.set_cursor_icon(CursorIcon::ResizeHorizontal);
                }
                if resp.dragged() {
                    if let Some(p) = resp.interact_pointer_pos() {
                        *wipe_frac = ((p.x - canvas_rect.left()) / canvas_rect.width().max(1.0))
                            .clamp(0.02, 0.98);
                    }
                }
                if resp.double_clicked() {
                    act.toggle_wipe = true;
                }
                ui.painter()
                    .circle_filled(r.center(), 14.0, theme::SURFACE_2);
                ui.painter().circle_stroke(
                    r.center(),
                    14.0,
                    Stroke::new(1.5, Color32::from_white_alpha(210)),
                );
                // Minimal left-right chevron pair `‹ ›`
                ui.painter().text(
                    r.center(),
                    Align2::CENTER_CENTER,
                    "‹ ›",
                    theme::font_semibold(13.0),
                    theme::TEXT_HI,
                );
            });
    }

    // Floating compare action bar just above HUD (or near bottom if HUD hidden)
    let bar_y = if hud_visible {
        (canvas_rect.bottom() - 144.0).max(canvas_rect.top() + 56.0)
    } else {
        (canvas_rect.bottom() - 56.0).max(canvas_rect.top() + 56.0)
    };
    egui::Area::new(Id::unique("cmp_action_pill"))
        .order(Order::Middle)
        .fixed_pos(pos2(canvas_rect.center().x, bar_y))
        .pivot(Align2::CENTER_TOP)
        .show(ctx, |ui| {
            theme::glass_frame(14).show(ui, |ui| {
                ui.horizontal(|ui| {
                    let is_diff = res.model == AiModelId::FluxImg2Img;
                    let is_sharp = res.model == AiModelId::UltraSharpV2_4x;
                    if ui
                        .add(
                            egui::Button::new(RichText::new(t.compare_scene_ai_btn).color(
                                if is_diff { Color32::WHITE } else { theme::TEXT_MID },
                            ))
                            .fill(if is_diff { theme::AI } else { theme::SURFACE_2 }),
                        )
                        .clicked()
                    {
                        act.set_reconstruct_mode = Some(ReconstructMode::FluxRealistic);
                    }
                    if ui
                        .add(
                            egui::Button::new(RichText::new(t.compare_sharp_btn).color(
                                if is_sharp { Color32::WHITE } else { theme::TEXT_MID },
                            ))
                            .fill(if is_sharp { theme::ACCENT } else { theme::SURFACE_2 }),
                        )
                        .clicked()
                    {
                        act.set_reconstruct_mode = Some(ReconstructMode::Quality);
                    }
                    ui.separator();
                    let mode_lbl = if wipe_mode {
                        t.compare_full_btn
                    } else {
                        t.compare_wipe_btn
                    };
                    if ui.button(mode_lbl).clicked() {
                        act.toggle_wipe = true;
                    }
                    ui.label(
                        RichText::new(t.compare_hold_original_hint)
                            .font(theme::font_mono(11.0))
                            .color(theme::TEXT_MID),
                    );
                    if ui
                        .add(
                            egui::Button::new(
                                RichText::new(t.save_png_btn).color(Color32::WHITE),
                            )
                            .fill(theme::ACCENT),
                        )
                        .clicked()
                    {
                        act.save_png = true;
                    }
                    if icon_button(ui, Icon::Close, t.discard_btn, false).clicked() {
                        act.discard = true;
                    }
                });
            });
        });

    act
}

/// F12 lightweight diagnostic overlay showing live scrub tiers, queue health & child count.
pub fn render_perf_overlay(
    ctx: &egui::Context,
    canvas_rect: Rect,
    stats: &ScrubStats,
    queue_len: usize,
    late_frames: u64,
    ai_backend: Option<&'static str>,
) {
    let p50 = stats
        .fresh_p50_ms
        .map(|v| format!("{v:.0} ms"))
        .unwrap_or_else(|| "—".into());
    let text = format!(
        "F12 Perf · SB {}/{} · T0/T1/T2 {}/{}/{} · Fresh p50: {p50} · Queue: {queue_len} · Late: {late_frames} · Children: {} · AI: {}",
        stats.storyboard_ready,
        stats.storyboard_total,
        stats.tier0_hits,
        stats.tier1_hits,
        stats.tier2_hits,
        ffmpeg::live_children(),
        ai_backend.unwrap_or("—"),
    );
    egui::Area::new(Id::unique("studio_perf_f12"))
        .order(Order::Tooltip)
        .interactable(false)
        .fixed_pos(pos2(canvas_rect.left() + 12.0, canvas_rect.top() + 10.0))
        .show(ctx, |ui| {
            theme::glass_frame(10).show(ui, |ui| {
                ui.label(
                    RichText::new(text)
                        .font(theme::font_mono(11.0))
                        .color(theme::TEXT_HI),
                );
            });
        });
}
