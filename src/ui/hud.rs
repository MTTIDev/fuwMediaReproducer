//! Floating draggable cinema video HUD, draggable image zoom toolbar & F12 diagnostics.

use eframe::egui::{
    self, pos2, vec2, Color32, CornerRadius, CursorIcon, Id, Order, PointerButton, Popup,
    PopupCloseBehavior, Pos2, Rect, RichText, Sense, Stroke, Vec2,
};

use crate::ffmpeg;
use crate::gl_renderer::FilterMode;
use crate::i18n::{Language, Texts};
use crate::media::format_time;
use crate::scrub_preview::{PreviewFrame, ScrubPreviewManager, ScrubStats};
use crate::settings::{AppSettings, VideoEnhanceMode};
use crate::theme::{self, Icon};
use crate::ui::seek_bar::{self, PreviewCardAnimState};
use crate::ui::widgets::{icon_button, icon_button_colored, segmented_control, studio_slider};
use crate::video_player::SPEEDS;
use crate::viewport::ZoomMode;
use crate::win_job;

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
    pub scrub_preview: &'a mut ScrubPreviewManager,
    pub preview_card_anim: &'a mut PreviewCardAnimState,
    pub scrub_pos: &'a mut Option<f64>,
    pub show_remaining: &'a mut bool,
    pub speed: f32,
    pub muted: bool,
    pub volume: f32,
    pub looping: bool,
    pub fullscreen: bool,
    pub settings: &'a mut AppSettings,
    pub filter_mode: &'a mut FilterMode,
}

#[derive(Default)]
pub struct HudActions {
    pub interact_active: bool,
    pub toggle_play: bool,
    pub scrub_started: bool,
    pub scrub_dragged_to: Option<f64>,
    pub scrub_live_preview: Option<PreviewFrame>,
    pub scrub_committed_to: Option<f64>,
    pub skip_delta: Option<f64>,
    pub step_back: bool,
    pub step_fwd: bool,
    pub set_speed: Option<f32>,
    pub toggle_mute: bool,
    pub set_volume: Option<f32>,
    pub toggle_loop: bool,
    pub toggle_fullscreen: bool,
    pub settings_changed: bool,
    pub zoom_delta: Option<f32>,
    pub zoom_fit: bool,
    pub zoom_1_to_1: bool,
    pub rotate_delta: i8,
    pub toggle_filter_mode: bool,
    pub save_frame_png: bool,
    pub bar_rect: Option<Rect>,
}

fn resolve_floating_pos(
    canvas_rect: Rect,
    bar_size: Vec2,
    norm_pos: Option<[f32; 2]>,
    default_norm: [f32; 2],
) -> Pos2 {
    let margin = 12.0;
    let avail_x = (canvas_rect.width() - margin * 2.0 - bar_size.x).max(0.0);
    let avail_y = (canvas_rect.height() - margin * 2.0 - bar_size.y).max(0.0);
    let [nx, ny] = norm_pos.unwrap_or(default_norm);
    pos2(
        canvas_rect.left() + margin + avail_x * nx.clamp(0.0, 1.0),
        canvas_rect.top() + margin + avail_y * ny.clamp(0.0, 1.0),
    )
}

#[allow(clippy::too_many_arguments)]
fn render_top_pill_grab(
    ui: &mut egui::Ui,
    ctx: &egui::Context,
    p: &theme::ThemePalette,
    grab_w: f32,
    canvas_rect: Rect,
    bar_sz: Vec2,
    bar_pos: Pos2,
    norm_pos: &mut Option<[f32; 2]>,
    act: &mut HudActions,
) {
    let (top_drag_r, top_drag_resp) =
        ui.allocate_exact_size(vec2(grab_w.max(80.0), 7.0), Sense::click_and_drag());
    if top_drag_resp.hovered() || top_drag_resp.dragged() {
        ctx.set_cursor_icon(if top_drag_resp.dragged() {
            CursorIcon::Grabbing
        } else {
            CursorIcon::Grab
        });
        let pill = Rect::from_center_size(top_drag_r.center(), vec2(44.0, 3.5));
        ui.painter()
            .rect_filled(pill, CornerRadius::same(2), p.hairline_strong);
    } else {
        let pill = Rect::from_center_size(top_drag_r.center(), vec2(32.0, 2.5));
        ui.painter()
            .rect_filled(pill, CornerRadius::same(2), p.hairline);
    }
    if top_drag_resp.dragged_by(PointerButton::Primary) {
        let d = top_drag_resp.drag_delta();
        if d != Vec2::ZERO {
            *norm_pos = Some(drag_to_norm_pos(canvas_rect, bar_sz, bar_pos, d));
        }
        act.interact_active = true;
    }
    if top_drag_resp.drag_stopped() {
        act.settings_changed = true;
    }
    if top_drag_resp.double_clicked() {
        *norm_pos = None;
        act.settings_changed = true;
    }
}

#[allow(clippy::too_many_arguments)]
fn render_side_grip(
    ui: &mut egui::Ui,
    ctx: &egui::Context,
    p: &theme::ThemePalette,
    tip: &str,
    canvas_rect: Rect,
    bar_sz: Vec2,
    bar_pos: Pos2,
    norm_pos: &mut Option<[f32; 2]>,
    act: &mut HudActions,
) {
    let (grip_r, grip_resp) = ui.allocate_exact_size(vec2(18.0, 30.0), Sense::click_and_drag());
    if grip_resp.hovered() || grip_resp.dragged() {
        ctx.set_cursor_icon(if grip_resp.dragged() {
            CursorIcon::Grabbing
        } else {
            CursorIcon::Grab
        });
    }
    theme::paint_icon(
        ui.painter(),
        Rect::from_center_size(grip_r.center(), vec2(14.0, 14.0)),
        Icon::Grip,
        if grip_resp.hovered() || grip_resp.dragged() {
            p.text_hi
        } else {
            p.text_lo
        },
    );
    if grip_resp.dragged_by(PointerButton::Primary) {
        let d = grip_resp.drag_delta();
        if d != Vec2::ZERO {
            *norm_pos = Some(drag_to_norm_pos(canvas_rect, bar_sz, bar_pos, d));
        }
        act.interact_active = true;
    }
    if grip_resp.drag_stopped() {
        act.settings_changed = true;
    }
    if grip_resp.double_clicked() {
        *norm_pos = None;
        act.settings_changed = true;
    }
    grip_resp.on_hover_text(tip);
}

fn drag_to_norm_pos(
    canvas_rect: Rect,
    bar_size: Vec2,
    cur_pos: Pos2,
    delta: Vec2,
) -> [f32; 2] {
    let margin = 12.0;
    let avail_x = (canvas_rect.width() - margin * 2.0 - bar_size.x).max(1.0);
    let avail_y = (canvas_rect.height() - margin * 2.0 - bar_size.y).max(1.0);
    let nx = ((cur_pos.x + delta.x) - (canvas_rect.left() + margin)) / avail_x;
    let ny = ((cur_pos.y + delta.y) - (canvas_rect.top() + margin)) / avail_y;
    [nx.clamp(0.0, 1.0), ny.clamp(0.0, 1.0)]
}

/// Renders the pinned-speaker volume mute button + flicker-free hover-expanding slider to its left.
fn render_volume_cluster(
    ui: &mut egui::Ui,
    ctx: &egui::Context,
    p: &theme::ThemePalette,
    t: &Texts,
    muted: bool,
    volume: f32,
    act: &mut HudActions,
) {
    let vol_id = Id::unique("hud_vol_cluster");
    let drag_id = Id::unique("hud_vol_dragging");
    let hover_ts_id = Id::unique("hud_vol_hover_ts");

    let was_dragging: bool = ctx.data(|d| d.get_temp(drag_id)).unwrap_or(false);
    let last_hover_ts: Option<f64> = ctx.data(|d| d.get_temp(hover_ts_id));
    let now_time = ui.input(|i| i.time);
    let within_grace = last_hover_ts.is_some_and(|ts| (now_time - ts) < 0.22);

    let want_open = was_dragging || within_grace;
    let exp_t = ctx.animate_bool_with_time(vol_id, want_open, 0.14);
    if want_open && !was_dragging && last_hover_ts.is_some() {
        ctx.request_repaint_after(std::time::Duration::from_millis(24));
    }

    // 1. Pinned speaker button FIRST in right_to_left so its screen X NEVER jumps when slider opens!
    let vol_icon = if muted || volume <= 0.01 {
        Icon::VolumeMute
    } else if volume < 0.35 {
        Icon::VolumeLow
    } else if volume < 0.72 {
        Icon::VolumeMid
    } else {
        Icon::VolumeHigh
    };
    let mute_resp = icon_button(ui, vol_icon, t.mute_tip, muted);
    if mute_resp.clicked() {
        act.toggle_mute = true;
    }

    // 2. Smooth custom horizontal track expanding strictly to the LEFT of the speaker button.
    let slider_w = (96.0 * exp_t).round();
    let mut active_rect = mute_resp.rect;
    let mut now_dragging = false;

    if slider_w >= 4.0 {
        let (hit_rect, s_resp) =
            ui.allocate_exact_size(vec2(slider_w, 28.0), Sense::click_and_drag());
        active_rect = active_rect.union(hit_rect);
        if s_resp.hovered() || s_resp.dragged() {
            ctx.set_cursor_icon(CursorIcon::PointingHand);
        }

        let track_inner = hit_rect.shrink2(vec2(7.0, 0.0));
        let cur_v = if muted { 0.0 } else { volume.clamp(0.0, 1.0) };
        let mut next_v = cur_v;
        let mut changed = false;

        if (s_resp.clicked() || s_resp.dragged()) && track_inner.width() > 2.0 {
            if let Some(ptr) = s_resp
                .interact_pointer_pos()
                .or_else(|| ctx.pointer_latest_pos())
            {
                next_v = ((ptr.x - track_inner.left()) / track_inner.width()).clamp(0.0, 1.0);
                changed = true;
            }
        }
        now_dragging = s_resp.dragged();

        if changed {
            act.set_volume = Some(next_v);
            act.interact_active = true;
        }

        let rail_h: f32 = if s_resp.hovered() || now_dragging {
            5.5
        } else {
            4.0
        };
        let rail_r = CornerRadius::same((rail_h * 0.5).ceil() as u8);
        let rail_rect = Rect::from_center_size(
            track_inner.center(),
            vec2(track_inner.width().max(2.0), rail_h),
        );
        ui.painter()
            .rect_filled(rail_rect, rail_r, p.track_rail);

        let vis_frac = if changed { next_v } else { cur_v };
        let kx = rail_rect.left() + rail_rect.width() * vis_frac;
        if vis_frac > 0.005 {
            let fill_rect = Rect::from_min_max(rail_rect.min, pos2(kx, rail_rect.bottom()));
            ui.painter().rect_filled(fill_rect, rail_r, p.accent);
        }

        if exp_t > 0.25 {
            let kr = if now_dragging { 6.5 } else { 5.5 } * exp_t.min(1.0);
            let kc = pos2(kx, rail_rect.center().y);
            ui.painter()
                .circle_filled(kc, kr + 1.2, Color32::from_black_alpha(75));
            ui.painter().circle(
                kc,
                kr,
                Color32::WHITE,
                Stroke::new(1.0, Color32::from_black_alpha(40)),
            );
        }

        if s_resp.hovered() || now_dragging {
            s_resp.on_hover_text(format!("{}%", (vis_frac * 100.0).round() as i32));
        }
    }

    // Expanded bounding box bridges any seam between speaker icon and slider + supports scroll wheel.
    let expanded_zone = active_rect.expand2(vec2(10.0, 10.0));
    let pointer_in_zone = ctx
        .pointer_hover_pos()
        .is_some_and(|pos| expanded_zone.contains(pos));

    if pointer_in_zone {
        let scroll_y = ui.input(|i| i.smooth_scroll_delta.y);
        if scroll_y.abs() > 2.0 {
            let step = if scroll_y > 0.0 { 0.05 } else { -0.05 };
            let base_v = if muted { 0.0 } else { volume };
            act.set_volume = Some((base_v + step).clamp(0.0, 1.0));
            act.interact_active = true;
        }
        ctx.data_mut(|d| d.insert_temp(hover_ts_id, now_time));
    }
    if now_dragging {
        ctx.data_mut(|d| d.insert_temp(hover_ts_id, now_time));
        act.interact_active = true;
    }
    ctx.data_mut(|d| d.insert_temp(drag_id, now_dragging));
}

pub fn render_video_hud(ctx: &egui::Context, state: &mut HudState<'_>) -> HudActions {
    let mut act = HudActions::default();
    if state.alpha <= 0.01 && state.scrub_pos.is_none() {
        return act;
    }

    let p = theme::palette();
    let t = state.t;
    let ppp = ctx.pixels_per_point();
    let hud_w = (state.canvas_rect.width() - 48.0).clamp(360.0, 960.0);
    let compact = hud_w < 560.0;

    let size_id = Id::unique("studio_video_hud_size");
    let prev_sz: Vec2 = ctx
        .data(|d| d.get_temp(size_id))
        .unwrap_or_else(|| vec2(hud_w, 86.0));
    let hud_pos = resolve_floating_pos(
        state.canvas_rect,
        prev_sz,
        state.settings.video_hud_pos,
        [0.5, 1.0],
    );

    let mut hovered_track_rect: Option<Rect> = None;
    let mut card_t: Option<f64> = None;
    let mut card_preview: Option<PreviewFrame> = None;
    let effective_alpha = if state.scrub_pos.is_some() {
        1.0
    } else {
        state.alpha
    };

    let area_resp = egui::Area::new(Id::unique("studio_video_hud"))
        .order(Order::Middle)
        .fixed_pos(hud_pos)
        .show(ctx, |ui| {
            ui.set_width(hud_w);
            ui.multiply_opacity(effective_alpha);

            theme::glass_frame(theme::R_HUD).show(ui, |ui| {
                render_top_pill_grab(
                    ui,
                    ctx,
                    p,
                    ui.available_width(),
                    state.canvas_rect,
                    prev_sz,
                    hud_pos,
                    &mut state.settings.video_hud_pos,
                    &mut act,
                );

                // Row 1: Elapsed · Seek bar · Total / Remaining
                let dur = state.duration.max(0.01);
                let pos_now = state.scrub_pos.unwrap_or(state.pos_secs).clamp(0.0, dur);

                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 10.0;

                    ui.label(
                        RichText::new(format_time(pos_now))
                            .font(theme::font_mono(12.0))
                            .color(p.text_hi),
                    );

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
                    let drag_prev_id = Id::unique("hud_seek_prev_t");
                    let prev_drag_t: Option<f64> = ctx.data(|d| d.get_temp(drag_prev_id));
                    if seek_out.released_t.is_some() || seek_out.clicked_t.is_some() {
                        ctx.data_mut(|d| d.remove::<f64>(drag_prev_id));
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
                    if let Some(pt) = preview_target {
                        let card_side = if state.video_dims[1] > state.video_dims[0] {
                            (200.0 * ppp).round() as u32
                        } else {
                            (240.0 * ppp).round() as u32
                        };
                        let slow_drag = seek_out.dragging_t.is_some_and(|dt| {
                            prev_drag_t.is_none_or(|prev| (dt - prev).abs() <= 1.5)
                        });
                        if let Some(dt) = seek_out.dragging_t {
                            ctx.data_mut(|d| d.insert_temp(drag_prev_id, dt));
                        }
                        let pf = if slow_drag {
                            state.scrub_preview.request_fine_scrub(pt, card_side)
                        } else {
                            state.scrub_preview.request(
                                pt,
                                seek_out.track_rect.width() * ppp,
                                card_side,
                            )
                        };
                        if seek_out.dragging_t.is_some() {
                            act.scrub_live_preview = pf.clone();
                        }
                        card_preview = pf;
                        hovered_track_rect = Some(seek_out.track_rect);
                        card_t = Some(pt);
                        act.interact_active = true;
                    } else if state.scrub_pos.is_none() {
                        ctx.data_mut(|d| d.remove::<f64>(drag_prev_id));
                        state.scrub_preview.end_hover();
                    }

                    let dur_resp = ui.add_sized(
                        vec2(dur_w, 20.0),
                        egui::Button::new(
                            RichText::new(rem_str)
                                .font(theme::font_mono(12.0))
                                .color(p.text_mid),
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

                // Row 2: Grip · Play · Frame Step · Seek · Volume · Speed · Loop · Enhance · More · Fullscreen
                ui.horizontal(|ui| {
                    ui.set_min_height(36.0);
                    ui.spacing_mut().item_spacing.x = 4.0;

                    render_side_grip(
                        ui,
                        ctx,
                        p,
                        t.hud_drag_tip,
                        state.canvas_rect,
                        prev_sz,
                        hud_pos,
                        &mut state.settings.video_hud_pos,
                        &mut act,
                    );

                    let (play_r, play_resp) =
                        ui.allocate_exact_size(vec2(36.0, 36.0), Sense::click());
                    if play_resp.hovered() {
                        ctx.set_cursor_icon(CursorIcon::PointingHand);
                    }
                    let play_bg = if play_resp.is_pointer_button_down_on() {
                        p.accent_pressed
                    } else if play_resp.hovered() {
                        p.hover
                    } else {
                        p.play_btn_idle
                    };
                    ui.painter().circle_filled(play_r.center(), 17.0, play_bg);
                    let morph_t = ctx.animate_bool_with_time(play_resp.id, state.playing, 0.12);
                    theme::paint_play_pause_morph(
                        ui.painter(),
                        play_r.shrink(8.0),
                        morph_t,
                        p.text_hi,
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

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;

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
                                    *state.filter_mode = match *state.filter_mode {
                                        FilterMode::SharpLanczos => FilterMode::PixelNearest,
                                        FilterMode::PixelNearest => FilterMode::SharpLanczos,
                                    };
                                    act.toggle_filter_mode = true;
                                }
                                ui.separator();
                                if ui.button(t.save_frame_png).clicked() {
                                    act.save_frame_png = true;
                                }
                            });

                        // Real-time GPU Video Enhance popover
                        let enh_active = state.settings.video_enhance_mode != VideoEnhanceMode::Off;
                        let enh_resp = icon_button_colored(
                            ui,
                            Icon::Enhance,
                            t.video_enhance_tip,
                            enh_active,
                            p.accent,
                            vec2(32.0, 32.0),
                            18.0,
                        );
                        if enh_active {
                            ui.painter().circle_filled(
                                pos2(enh_resp.rect.right() - 5.0, enh_resp.rect.top() + 5.0),
                                3.0,
                                p.accent_hover,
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
                                        .color(p.text_hi),
                                );
                                ui.add_space(6.0);
                                if segmented_control(
                                    ui,
                                    "hud_vid_enh",
                                    &mut state.settings.video_enhance_mode,
                                    &[
                                        (VideoEnhanceMode::Off, t.enhance_off_btn),
                                        (VideoEnhanceMode::GpuRestore, t.enhance_gpu_btn),
                                    ],
                                ) {
                                    act.settings_changed = true;
                                }
                                if state.settings.video_enhance_mode == VideoEnhanceMode::GpuRestore
                                {
                                    ui.add_space(8.0);
                                    let pct = (state.settings.video_restore_strength * 100.0)
                                        .round()
                                        as u32;
                                    let badge = format!("{pct}%");
                                    if studio_slider(
                                        ui,
                                        "hud_vid_strength",
                                        &mut state.settings.video_restore_strength,
                                        0.0,
                                        1.0,
                                        &badge,
                                    ) {
                                        act.settings_changed = true;
                                    }
                                }
                            });

                        if icon_button(ui, Icon::Loop, t.loop_tip, state.looping).clicked() {
                            act.toggle_loop = true;
                        }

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
                                        .color(p.text_hi),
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
                                            RichText::new(format!("{s}×"))
                                                .font(theme::font_mono(12.0)),
                                        )
                                        .clicked()
                                    {
                                        act.set_speed = Some(s);
                                    }
                                }
                            });

                        render_volume_cluster(
                            ui,
                            ctx,
                            p,
                            t,
                            state.muted,
                            state.volume,
                            &mut act,
                        );
                    });
                });
            });
        });

    let measured_sz = area_resp.response.rect.size();
    ctx.data_mut(|d| d.insert_temp(size_id, measured_sz));

    if area_resp.response.hovered() || Popup::is_any_open(ctx) {
        act.interact_active = true;
    }

    if let (Some(tr), Some(pt)) = (hovered_track_rect, card_t) {
        seek_bar::render_scrub_preview_card(
            ctx,
            state.preview_card_anim,
            state.canvas_rect,
            area_resp.response.rect,
            tr,
            pt,
            state.duration,
            state.video_dims,
            card_preview.as_ref(),
            state.scrub_stats.unindexed,
            state.scrub_stats.hdr_fallback,
            t,
        );
    } else {
        state.preview_card_anim.reset();
    }

    act
}

/// Centered minimal draggable floating glass toolbar for image viewing,
/// sharing the same visual grammar as the Video HUD (`⋮⋮  –  Fit  +  1:1  |  ↺  ↻  💾  ⋯  ⛶`).
#[allow(clippy::too_many_arguments)]
pub fn render_image_toolbar(
    ctx: &egui::Context,
    canvas_rect: Rect,
    alpha: f32,
    t: &Texts,
    lang: Language,
    zoom_mode: ZoomMode,
    phys_scale: f32,
    fullscreen: bool,
    is_one_to_one: bool,
    filter_mode: &mut FilterMode,
    settings: &mut AppSettings,
) -> HudActions {
    let mut act = HudActions::default();
    if alpha <= 0.01 {
        return act;
    }

    let p = theme::palette();
    let size_id = Id::unique("studio_image_toolbar_size");
    let prev_sz: Vec2 = ctx
        .data(|d| d.get_temp(size_id))
        .unwrap_or_else(|| vec2(380.0, 52.0));
    let bar_pos = resolve_floating_pos(canvas_rect, prev_sz, settings.image_hud_pos, [0.5, 1.0]);

    let area_resp = egui::Area::new(Id::unique("studio_image_toolbar"))
        .order(Order::Middle)
        .fixed_pos(bar_pos)
        .show(ctx, |ui| {
            ui.multiply_opacity(alpha);
            theme::glass_frame(theme::R_HUD).show(ui, |ui| {
                let grab_w = (prev_sz.x - 26.0).clamp(180.0, 520.0);
                render_top_pill_grab(
                    ui,
                    ctx,
                    p,
                    grab_w,
                    canvas_rect,
                    prev_sz,
                    bar_pos,
                    &mut settings.image_hud_pos,
                    &mut act,
                );

                ui.horizontal(|ui| {
                    ui.set_min_height(34.0);
                    ui.spacing_mut().item_spacing.x = 4.0;

                    render_side_grip(
                        ui,
                        ctx,
                        p,
                        t.hud_drag_tip,
                        canvas_rect,
                        prev_sz,
                        bar_pos,
                        &mut settings.image_hud_pos,
                        &mut act,
                    );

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
                                    .color(p.text_hi),
                            )
                            .min_size(vec2(52.0, 28.0))
                            .fill(Color32::TRANSPARENT)
                            .stroke(Stroke::NONE)
                            .corner_radius(CornerRadius::same(theme::R_CTRL)),
                        )
                        .on_hover_text(t.fit_tip);
                    if fit_resp.hovered() {
                        ctx.set_cursor_icon(CursorIcon::PointingHand);
                    }
                    if fit_resp.clicked() {
                        act.zoom_fit = true;
                    }
                    if icon_button(ui, Icon::ZoomIn, t.zoom_in_tip, false).clicked() {
                        act.zoom_delta = Some(1.25);
                    }
                    if icon_button(ui, Icon::ZoomOneToOne, t.actual_size_tip, is_one_to_one).clicked()
                    {
                        act.zoom_1_to_1 = true;
                    }

                    // Minimal vertical separator between Zoom controls and Transform/View controls
                    let (sep_r, _) = ui.allocate_exact_size(vec2(6.0, 20.0), Sense::hover());
                    ui.painter().line_segment(
                        [
                            pos2(sep_r.center().x, sep_r.top() + 1.0),
                            pos2(sep_r.center().x, sep_r.bottom() - 1.0),
                        ],
                        Stroke::new(1.0, p.hairline),
                    );

                    if icon_button(ui, Icon::RotateCcw, t.rot_ccw_tip, false).clicked() {
                        act.rotate_delta = -1;
                    }
                    if icon_button(ui, Icon::RotateCw, t.rot_cw_tip, false).clicked() {
                        act.rotate_delta = 1;
                    }
                    if icon_button(ui, Icon::Save, t.save_frame_png, false).clicked() {
                        act.save_frame_png = true;
                    }

                    let chev_resp = icon_button(
                        ui,
                        Icon::More,
                        t.more_tip,
                        *filter_mode == FilterMode::PixelNearest,
                    );
                    Popup::from_toggle_button_response(&chev_resp)
                        .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
                        .frame(theme::popover_frame())
                        .show(|ui| {
                            ui.set_min_width(210.0);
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
                        });

                    let fs_icon = if fullscreen {
                        Icon::ExitFullscreen
                    } else {
                        Icon::Fullscreen
                    };
                    if icon_button(ui, fs_icon, t.fullscreen_tip, fullscreen).clicked() {
                        act.toggle_fullscreen = true;
                    }
                });
            });
        });

    let rect = area_resp.response.rect;
    ctx.data_mut(|d| d.insert_temp(size_id, rect.size()));
    act.bar_rect = Some(rect);

    if area_resp.response.hovered() || Popup::is_any_open(ctx) {
        act.interact_active = true;
    }
    act
}

/// F12 lightweight diagnostic overlay showing scrub engine, tiers, queue health, RAM & child count.
pub fn render_perf_overlay(
    ctx: &egui::Context,
    canvas_rect: Rect,
    stats: &ScrubStats,
    queue_len: usize,
    late_frames: u64,
) {
    let p = theme::palette();
    let p50 = stats
        .fresh_p50_ms
        .map(|v| format!("{v:.1} ms"))
        .unwrap_or_else(|| "—".into());
    let ram = win_job::process_memory_mb()
        .map(|(ws, priv_mb)| format!("{ws:.0}/{priv_mb:.0} MB"))
        .unwrap_or_else(|| "—".into());
    let text = format!(
        "F12 · {} · SB {}/{} · T0/T1/T2 {}/{}/{} · Hover p50: {p50} · Q: {queue_len} · Late: {late_frames} · RAM: {ram} · Children: {}",
        stats.engine,
        stats.storyboard_ready,
        stats.storyboard_total,
        stats.tier0_hits,
        stats.tier1_hits,
        stats.tier2_hits,
        ffmpeg::live_children(),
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
                        .color(p.text_hi),
                );
            });
        });
}
