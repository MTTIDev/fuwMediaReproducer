//! 44 px single-row studio top bar (and fullscreen auto-hiding overlay).

use eframe::egui::{
    self, pos2, vec2, Color32, CornerRadius, CursorIcon, Id, Key, Order, Popup,
    PopupCloseBehavior, Rect, RichText, Sense, Stroke,
};

use crate::i18n::{Language, Texts};
use crate::media::{Filter, SortKey};
use crate::theme::{self, Icon};
use crate::ui::widgets::{icon_button, middle_ellipsis, pill_chip, segmented_control, toggle_switch};
use crate::ui::ViewMode;

pub const TOP_BAR_H: f32 = 44.0;
const SLIDESHOW_INTERVALS: [u64; 4] = [2, 3, 5, 10];

pub struct TopBarState<'a> {
    pub lang: Language,
    pub t: &'a Texts,
    pub dir_name: Option<String>,
    pub file_name: Option<String>,
    pub selected_idx: Option<usize>,
    pub total_items: usize,
    pub view_mode: &'a mut ViewMode,
    pub filter: &'a mut Filter,
    pub sort_key: &'a mut SortKey,
    pub sort_asc: &'a mut bool,
    pub recursive: &'a mut bool,
    pub search_query: &'a mut String,
    pub search_open: &'a mut bool,
    pub focus_search_next: &'a mut bool,
    pub jump_input: &'a mut String,
    pub jump_editing: &'a mut bool,
    pub focus_jump_next: &'a mut bool,
    pub slideshow: &'a mut bool,
    pub slideshow_secs: &'a mut u64,
    pub show_filmstrip: &'a mut bool,
    pub show_info: &'a mut bool,
    pub fullscreen: bool,
    pub has_current: bool,
}

#[derive(Default)]
pub struct TopBarActions {
    pub open_folder: bool,
    pub open_file: bool,
    pub rescan: bool,
    pub filter_changed: bool,
    pub sort_changed: bool,
    pub commit_jump: bool,
    pub toggle_fullscreen: bool,
    pub toggle_theme: bool,
    pub request_delete: bool,
    pub open_settings: bool,
    pub open_shortcuts: bool,
    pub slideshow_toggled: bool,
}

fn draw_row_contents(ui: &mut egui::Ui, state: &mut TopBarState<'_>) -> TopBarActions {
    let p = theme::palette();
    let mut act = TopBarActions::default();
    let t = state.t;
    let lang = state.lang;
    let row = ui.available_rect_before_wrap();
    let row = Rect::from_min_size(row.min, vec2(row.width(), 32.0));
    let center_w = 166.0_f32;
    let center_rect = Rect::from_center_size(pos2(row.center().x, row.center().y), vec2(center_w, 30.0));

    // Right tools region width (reserve enough so centered switcher never overlaps).
    let right_w = if *state.search_open { 406.0 } else { 252.0 };
    let right_min_x = (row.right() - right_w).max(center_rect.right() + 10.0);
    let left_max_x = (center_rect.left() - 10.0).max(row.left() + 80.0);

    // 1. Left region: Logo + Breadcrumb + Counter/Jump.
    let left_rect = Rect::from_min_max(row.min, pos2(left_max_x, row.max.y));
    ui.scope_builder(egui::UiBuilder::new().max_rect(left_rect), |ui| {
        ui.set_clip_rect(left_rect);
        ui.horizontal_centered(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            let (logo_r, _) = ui.allocate_exact_size(vec2(20.0, 20.0), Sense::hover());
            theme::paint_icon(ui.painter(), logo_r, Icon::Logo, p.accent);

            if state.total_items > 0 {
                let counter_txt = format!(
                    "{} / {}",
                    state.selected_idx.map(|i| i + 1).unwrap_or(0),
                    state.total_items
                );
                let show_jump = *state.jump_editing || *state.focus_jump_next;
                if show_jump {
                    let resp = ui.add(
                        egui::TextEdit::singleline(state.jump_input)
                            .id(Id::unique("top_bar_jump_input"))
                            .font(theme::font_mono(12.0))
                            .desired_width(52.0),
                    );
                    if *state.focus_jump_next {
                        resp.request_focus();
                        *state.focus_jump_next = false;
                        *state.jump_editing = true;
                    }
                    if resp.lost_focus() {
                        *state.jump_editing = false;
                        if ui.input(|i| i.key_pressed(Key::Enter)) {
                            act.commit_jump = true;
                        }
                    } else if ui.input(|i| i.key_pressed(Key::Enter)) {
                        *state.jump_editing = false;
                        act.commit_jump = true;
                    }
                    ui.label(
                        RichText::new(format!("/ {}", state.total_items))
                            .font(theme::font_mono(11.5))
                            .color(p.text_lo),
                    );
                } else {
                    let c_resp = ui
                        .add(
                            egui::Button::new(
                                RichText::new(&counter_txt)
                                    .font(theme::font_mono(11.5))
                                    .color(p.text_mid),
                            )
                            .fill(p.surface_2)
                            .stroke(Stroke::new(1.0, p.hairline))
                            .corner_radius(CornerRadius::same(6)),
                        )
                        .on_hover_text("Ctrl+G");
                    if c_resp.hovered() {
                        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                    }
                    if c_resp.clicked() {
                        *state.jump_editing = true;
                        *state.focus_jump_next = true;
                    }
                }
            }

            let avail_crumb_chars = ((left_rect.width() - 135.0).max(40.0) / 7.2) as usize;
            if let Some(dir) = &state.dir_name {
                let dir_max = (avail_crumb_chars / 3).max(8);
                let file_max = avail_crumb_chars.saturating_sub(dir_max + 3).max(10);
                ui.label(
                    RichText::new(middle_ellipsis(dir, dir_max))
                        .font(theme::font_medium(12.5))
                        .color(p.text_mid),
                );
                if let Some(file) = &state.file_name {
                    ui.label(RichText::new("›").color(p.text_lo));
                    ui.label(
                        RichText::new(middle_ellipsis(file, file_max))
                            .font(theme::font_semibold(12.5))
                            .color(p.text_hi),
                    );
                }
            } else {
                ui.label(
                    RichText::new(t.app_name)
                        .font(theme::font_semibold(13.0))
                        .color(p.text_hi),
                );
            }
        });
    });

    // 2. Center segmented switcher (Viewer | Gallery).
    if center_rect.left() > left_rect.left() + 60.0 && center_rect.right() < right_min_x {
        ui.scope_builder(egui::UiBuilder::new().max_rect(center_rect), |ui| {
            ui.centered_and_justified(|ui| {
                segmented_control(
                    ui,
                    "view_mode_seg",
                    state.view_mode,
                    &[
                        (ViewMode::Viewer, t.viewer_btn),
                        (ViewMode::Gallery, t.gallery_btn),
                    ],
                );
            });
        });
    }

    // 3. Right action cluster.
    let right_rect = Rect::from_min_max(pos2(right_min_x, row.top()), row.max);
    ui.scope_builder(egui::UiBuilder::new().max_rect(right_rect), |ui| {
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 4.0;

            // Overflow more menu `⋯`
            let more_resp = icon_button(ui, Icon::More, t.more_tip, false);
            Popup::menu(&more_resp)
                .close_behavior(PopupCloseBehavior::CloseOnClick)
                .frame(theme::popover_frame())
                .show(|ui| {
                    ui.set_min_width(210.0);
                    let menu_item = |ui: &mut egui::Ui, icon: Icon, label: &str, shortcut: &str, enabled: bool| -> bool {
                        let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 28.0), Sense::click());
                        if enabled && resp.hovered() {
                            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                            ui.painter().rect_filled(r, CornerRadius::same(6), p.hover);
                        }
                        let fg = if !enabled {
                            p.text_disabled
                        } else if resp.hovered() {
                            p.text_hi
                        } else {
                            p.text_mid
                        };
                        let ir = Rect::from_center_size(pos2(r.left() + 14.0, r.center().y), vec2(15.0, 15.0));
                        theme::paint_icon(ui.painter(), ir, icon, fg);
                        ui.painter().text(
                            pos2(r.left() + 30.0, r.center().y),
                            egui::Align2::LEFT_CENTER,
                            label,
                            theme::font_medium(12.5),
                            fg,
                        );
                        if !shortcut.is_empty() {
                            ui.painter().text(
                                pos2(r.right() - 8.0, r.center().y),
                                egui::Align2::RIGHT_CENTER,
                                shortcut,
                                theme::font_mono(10.5),
                                p.text_lo,
                            );
                        }
                        enabled && resp.clicked()
                    };

                    if menu_item(ui, Icon::Folder, t.open_folder_btn, "Ctrl+O", true) {
                        act.open_folder = true;
                    }
                    if menu_item(ui, Icon::File, t.open_file_btn, "Ctrl+⇧+O", true) {
                        act.open_file = true;
                    }
                    if menu_item(ui, Icon::Slideshow, t.slideshow_label, "S", state.total_items > 1) {
                        *state.slideshow = !*state.slideshow;
                        act.slideshow_toggled = true;
                    }
                    if menu_item(ui, Icon::Trash, t.trash_btn, "Del", state.has_current) {
                        act.request_delete = true;
                    }
                    ui.separator();
                    if menu_item(ui, Icon::Keyboard, t.help_btn, "?", true) {
                        act.open_shortcuts = true;
                    }
                    if menu_item(ui, Icon::Settings, t.settings_btn, "Ctrl+,", true) {
                        act.open_settings = true;
                    }
                });

            // Quick Dark/Light theme toggle
            let theme_icon = if p.is_dark { Icon::Sun } else { Icon::Moon };
            if icon_button(ui, theme_icon, t.theme_toggle_tip, false).clicked() {
                act.toggle_theme = true;
            }

            // Fullscreen
            let fs_icon = if state.fullscreen {
                Icon::ExitFullscreen
            } else {
                Icon::Fullscreen
            };
            if icon_button(ui, fs_icon, t.fullscreen_tip, state.fullscreen).clicked() {
                act.toggle_fullscreen = true;
            }

            // Info drawer toggle
            if icon_button(ui, Icon::Info, t.info_tip, *state.show_info).clicked() {
                *state.show_info = !*state.show_info;
            }

            // Filmstrip toggle
            if *state.view_mode == ViewMode::Viewer
                && icon_button(ui, Icon::Filmstrip, t.strip_tip, *state.show_filmstrip).clicked()
            {
                *state.show_filmstrip = !*state.show_filmstrip;
            }

            // Filter & Sort Popover
            let filter_active = *state.filter != Filter::All || *state.recursive || *state.slideshow;
            let filter_resp = icon_button(ui, Icon::Filter, t.filter_tip, filter_active);
            Popup::from_toggle_button_response(&filter_resp)
                .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
                .frame(theme::popover_frame())
                .show(|ui| {
                    ui.set_min_width(250.0);
                    ui.label(
                        RichText::new(t.filter_tip)
                            .font(theme::font_semibold(12.5))
                            .color(p.text_hi),
                    );
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        for f in Filter::ALL {
                            if pill_chip(ui, f.label(lang), *state.filter == f).clicked()
                                && *state.filter != f
                            {
                                *state.filter = f;
                                act.filter_changed = true;
                            }
                        }
                    });
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(t.sort_label).color(p.text_mid));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let dir_lbl = if *state.sort_asc { t.sort_asc } else { t.sort_desc };
                            if pill_chip(ui, dir_lbl, false).clicked() {
                                *state.sort_asc = !*state.sort_asc;
                                act.sort_changed = true;
                            }
                            for k in SortKey::ALL {
                                if pill_chip(ui, k.label(lang), *state.sort_key == k).clicked()
                                    && *state.sort_key != k
                                {
                                    *state.sort_key = k;
                                    act.sort_changed = true;
                                }
                            }
                        });
                    });
                    ui.separator();
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(t.subfolders_chk).color(p.text_hi))
                            .on_hover_text(t.subfolders_tip);
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if toggle_switch(ui, state.recursive).changed() {
                                act.rescan = true;
                            }
                        });
                    });
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(t.slideshow_label).color(p.text_hi));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if toggle_switch(ui, state.slideshow).changed() {
                                act.slideshow_toggled = true;
                            }
                        });
                    });
                    if *state.slideshow {
                        ui.add_space(4.0);
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(t.slideshow_interval_label).color(p.text_mid),
                            );
                            for secs in SLIDESHOW_INTERVALS {
                                if pill_chip(ui, &format!("{secs}s"), *state.slideshow_secs == secs)
                                    .clicked()
                                {
                                    *state.slideshow_secs = secs;
                                }
                            }
                        });
                    }
                });

            // Expandable search
            if *state.search_open || !state.search_query.is_empty() {
                if !state.search_query.is_empty()
                    && icon_button(ui, Icon::Close, t.clear_search_tip, false).clicked()
                {
                    state.search_query.clear();
                    *state.search_open = false;
                    act.filter_changed = true;
                }
                let edit = ui.add(
                    egui::TextEdit::singleline(state.search_query)
                        .id(Id::unique("top_search_box"))
                        .desired_width(142.0)
                        .hint_text(t.search_hint),
                );
                if *state.focus_search_next {
                    edit.request_focus();
                    *state.focus_search_next = false;
                }
                if edit.changed() {
                    act.filter_changed = true;
                }
                if edit.lost_focus() && state.search_query.is_empty() {
                    *state.search_open = false;
                }
            } else if icon_button(ui, Icon::Search, "Ctrl+F", false).clicked() {
                *state.search_open = true;
                *state.focus_search_next = true;
            }
        });
    });

    ui.allocate_space(vec2(row.width(), 32.0));
    act
}

/// Renders the fixed 44 px top bar in windowed mode.
pub fn render_top_bar(
    ui: &mut egui::Ui,
    ctx: &egui::Context,
    state: &mut TopBarState<'_>,
) -> TopBarActions {
    let mut actions = TopBarActions::default();
    let ppp = ctx.pixels_per_point();
    let panel_resp = egui::Panel::top("studio_top_bar")
        .frame(theme::top_bar_frame())
        .exact_size(TOP_BAR_H)
        .show(ui, |ui| {
            actions = draw_row_contents(ui, state);
        });
    theme::paint_bottom_hairline(
        ui.painter(),
        panel_resp.response.rect,
        ppp,
    );
    actions
}

/// Renders the auto-hiding top bar overlay in fullscreen mode.
pub fn render_fullscreen_top_overlay(
    ctx: &egui::Context,
    alpha: f32,
    state: &mut TopBarState<'_>,
) -> TopBarActions {
    if alpha <= 0.01 {
        return TopBarActions::default();
    }
    let screen = ctx.viewport_rect();
    let mut actions = TopBarActions::default();
    egui::Area::new(Id::unique("fullscreen_top_overlay"))
        .order(Order::Middle)
        .fixed_pos(screen.min)
        .show(ctx, |ui| {
            ui.set_width(screen.width());
            ui.multiply_opacity(alpha);
            let p = theme::palette();
            let scrim_rect = Rect::from_min_size(screen.min, vec2(screen.width(), 56.0));
            if p.is_dark {
                theme::paint_vertical_scrim(ui.painter(), scrim_rect, 195, 0);
            } else {
                ui.painter().rect_filled(
                    scrim_rect,
                    CornerRadius::ZERO,
                    Color32::from_rgba_unmultiplied(p.base_rgb[0], p.base_rgb[1], p.base_rgb[2], 220),
                );
            }
            egui::Frame::new()
                .fill(Color32::TRANSPARENT)
                .inner_margin(egui::Margin::symmetric(12, 6))
                .show(ui, |ui| {
                    ui.set_min_height(32.0);
                    actions = draw_row_contents(ui, state);
                });
        });
    actions
}
