//! Main `eframe::App` implementation for LumenView.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::{DateTime, Local};
use crossbeam_channel::Receiver;
use eframe::egui::{
    self, pos2, vec2, Align, Align2, Color32, CornerRadius, CursorIcon, FontId, Id, Key,
    Order, PointerButton, Rect, RichText, ScrollArea, Sense, Stroke, StrokeKind, TextureOptions,
    Vec2,
};
use image::RgbaImage;

use crate::exif_info;
use crate::ffmpeg;
use crate::gl_renderer::{FilterMode, MediaGlRenderer};
use crate::image_loader::{to_color_image, ImageLoader};
use crate::media::{
    filter_indices, format_size, format_time, sort_items, spawn_scan, Filter, MediaItem,
    MediaKind, ScanResult, SortKey, IMAGE_EXTENSIONS, VIDEO_EXTENSIONS,
};
use crate::theme;
use crate::thumbnails::ThumbnailManager;
use crate::video_player::{FrameFormat, VideoFrame, VideoPlayer, SPEEDS};
use crate::viewport::{Viewport, ZoomMode};

const DEFAULT_MAX_IMAGE_SIDE: u32 = 8192;
const SLIDESHOW_INTERVALS: [u64; 4] = [2, 3, 5, 10];
const FILMSTRIP_HEIGHT: f32 = 104.0;
const FILMSTRIP_SLOT_W: f32 = 88.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViewMode {
    Viewer,
    Gallery,
}

pub struct LumenApp {
    current_dir: Option<PathBuf>,
    recursive: bool,
    all_items: Vec<MediaItem>,
    filtered_indices: Vec<usize>,
    selected_idx: Option<usize>,

    sort_key: SortKey,
    sort_asc: bool,
    filter: Filter,
    search_query: String,

    view_mode: ViewMode,
    show_filmstrip: bool,
    show_info: bool,
    show_help: bool,
    fullscreen: bool,

    gallery_thumb_size: f32,

    // Folder scanner state
    scan_generation: u64,
    scan_rx: Option<Receiver<ScanResult>>,
    scanning: bool,
    pending_select_path: Option<PathBuf>,

    // Media loaders, caches & GPU renderer
    image_loader: ImageLoader,
    thumbnails: ThumbnailManager,
    gl_renderer: Option<Arc<Mutex<MediaGlRenderer>>>,
    fallback_tex: Option<(u64, egui::TextureHandle)>,
    filter_mode: FilterMode,
    anim_started: Instant,
    exif_cache: Option<(PathBuf, Vec<(String, String)>)>,

    // Video playback & audio device
    audio_sink: Option<rodio::MixerDeviceSink>,
    video_player: Option<VideoPlayer>,
    video_volume: f32,
    video_muted: bool,
    video_loop: bool,
    video_speed: f32,
    scrub_pos: Option<f64>,

    // Unified zoom / pan / rotation
    viewport: Viewport,
    last_canvas_size: Vec2,

    // Quick jump & focus
    jump_input: String,
    focus_jump_next: bool,
    filmstrip_scroll_to_selected: bool,

    // Slideshow
    slideshow: bool,
    slideshow_secs: u64,
    slideshow_tick: Instant,

    // Delete to trash modal
    pending_delete: Option<MediaItem>,
    skip_delete_confirm: bool,

    // Ephemeral toast
    toast: Option<(String, Instant)>,
    last_title: String,
}

impl LumenApp {
    pub fn new(cc: &eframe::CreationContext<'_>, initial_path: Option<PathBuf>) -> Self {
        theme::apply_theme(&cc.egui_ctx);

        let mut audio_sink = rodio::DeviceSinkBuilder::open_default_sink().ok();
        if let Some(sink) = &mut audio_sink {
            sink.log_on_drop(false);
        }

        let ctx = &cc.egui_ctx;
        let gl_renderer = cc
            .gl
            .as_ref()
            .and_then(|gl| MediaGlRenderer::new(gl).ok())
            .map(|r| Arc::new(Mutex::new(r)));
        let max_image_side = gl_renderer
            .as_ref()
            .map(|r| r.lock().unwrap_or_else(|e| e.into_inner()).max_texture_side())
            .unwrap_or(DEFAULT_MAX_IMAGE_SIDE);

        let image_loader = ImageLoader::new(ctx, 4, max_image_side);
        let thumbnails = ThumbnailManager::new(ctx, ffmpeg::available());

        let mut app = Self {
            current_dir: None,
            recursive: false,
            all_items: Vec::new(),
            filtered_indices: Vec::new(),
            selected_idx: None,

            sort_key: SortKey::Name,
            sort_asc: true,
            filter: Filter::All,
            search_query: String::new(),

            view_mode: ViewMode::Viewer,
            show_filmstrip: true,
            show_info: false,
            show_help: false,
            fullscreen: false,

            gallery_thumb_size: 176.0,

            scan_generation: 0,
            scan_rx: None,
            scanning: false,
            pending_select_path: None,

            image_loader,
            thumbnails,
            gl_renderer,
            fallback_tex: None,
            filter_mode: FilterMode::SharpLanczos,
            anim_started: Instant::now(),
            exif_cache: None,

            audio_sink,
            video_player: None,
            video_volume: 1.0,
            video_muted: false,
            video_loop: false,
            video_speed: 1.0,
            scrub_pos: None,

            viewport: Viewport::default(),
            last_canvas_size: vec2(1000.0, 600.0),

            jump_input: String::new(),
            focus_jump_next: false,
            filmstrip_scroll_to_selected: false,

            slideshow: false,
            slideshow_secs: 4,
            slideshow_tick: Instant::now(),

            pending_delete: None,
            skip_delete_confirm: false,

            toast: None,
            last_title: String::from("LumenView"),
        };

        if let Some(path) = initial_path {
            app.open_path(path, ctx);
        }

        app
    }

    fn show_toast(&mut self, msg: impl Into<String>) {
        self.toast = Some((msg.into(), Instant::now()));
    }

    fn current_item(&self) -> Option<&MediaItem> {
        let f_idx = self.selected_idx?;
        let raw_idx = *self.filtered_indices.get(f_idx)?;
        self.all_items.get(raw_idx)
    }

    fn stop_video(&mut self) {
        if let Some(mut player) = self.video_player.take() {
            player.stop();
        }
        self.scrub_pos = None;
    }

    fn open_path(&mut self, path: PathBuf, ctx: &egui::Context) {
        if path.is_dir() {
            self.start_scan(path, None, ctx);
        } else if path.is_file() {
            let is_image = crate::media::classify(&path) == Some(MediaKind::Image);
            if let Some(parent) = path.parent() {
                self.start_scan(parent.to_path_buf(), Some(path.clone()), ctx);
                if is_image {
                    self.image_loader.request(&path, &[]);
                }
            }
        } else {
            self.show_toast("Ruta no encontrada");
        }
    }

    fn start_scan(&mut self, dir: PathBuf, target_file: Option<PathBuf>, ctx: &egui::Context) {
        let same_dir = self.current_dir.as_deref() == Some(dir.as_path());
        if !same_dir {
            self.stop_video();
            self.image_loader.clear();
            self.thumbnails.clear();
            self.all_items.clear();
            self.filtered_indices.clear();
            self.selected_idx = None;
            self.exif_cache = None;
            self.viewport.reset_all();
        }
        self.current_dir = Some(dir.clone());
        self.pending_select_path = target_file;
        self.scan_generation = self.scan_generation.wrapping_add(1);
        self.scanning = true;
        self.scan_rx = Some(spawn_scan(
            dir,
            self.recursive,
            self.scan_generation,
            self.sort_key,
            self.sort_asc,
        ));
        self.update_title(ctx);
        ctx.request_repaint();
    }

    fn poll_scan(&mut self, ctx: &egui::Context) {
        let Some(rx) = &self.scan_rx else {
            return;
        };
        match rx.try_recv() {
            Ok(res) => {
                if res.generation == self.scan_generation {
                    self.scanning = false;
                    self.scan_rx = None;
                    self.all_items = res.items;
                    let target = self
                        .pending_select_path
                        .take()
                        .or_else(|| self.current_item().map(|i| i.path.clone()));
                    self.rebuild_filtered(target.as_deref(), ctx);
                    ctx.request_repaint();
                }
            }
            Err(crossbeam_channel::TryRecvError::Empty) => {
                ctx.request_repaint_after(Duration::from_millis(16));
            }
            Err(crossbeam_channel::TryRecvError::Disconnected) => {
                self.scanning = false;
                self.scan_rx = None;
            }
        }
    }

    fn resort_items(&mut self, ctx: &egui::Context) {
        let keep = self.current_item().map(|i| i.path.clone());
        sort_items(&mut self.all_items, self.sort_key, self.sort_asc);
        self.rebuild_filtered(keep.as_deref(), ctx);
    }

    fn rebuild_filtered(&mut self, preferred_path: Option<&Path>, ctx: &egui::Context) {
        self.filtered_indices = filter_indices(&self.all_items, self.filter, &self.search_query);
        if self.filtered_indices.is_empty() {
            self.selected_idx = None;
            self.stop_video();
            self.jump_input.clear();
            self.update_title(ctx);
            return;
        }

        let target_idx = preferred_path
            .and_then(|p| {
                self.filtered_indices
                    .iter()
                    .position(|&raw| paths_equal(&self.all_items[raw].path, p))
            })
            .unwrap_or(0);

        self.select_index(target_idx, ctx, false);
    }

    fn select_index(&mut self, idx: usize, ctx: &egui::Context, force_reload: bool) {
        if self.filtered_indices.is_empty() {
            self.selected_idx = None;
            self.stop_video();
            self.update_title(ctx);
            return;
        }
        let idx = idx.min(self.filtered_indices.len() - 1);
        let new_path = self.all_items[self.filtered_indices[idx]].path.clone();
        let same_file = !force_reload
            && self
                .current_item()
                .map(|cur| paths_equal(&cur.path, &new_path))
                .unwrap_or(false);

        self.selected_idx = Some(idx);
        self.jump_input = (idx + 1).to_string();
        self.filmstrip_scroll_to_selected = true;
        self.slideshow_tick = Instant::now();

        if same_file {
            self.update_title(ctx);
            return;
        }

        self.viewport.reset_all();
        self.anim_started = Instant::now();
        self.exif_cache = None;
        self.stop_video();

        let kind = self.all_items[self.filtered_indices[idx]].kind;
        match kind {
            MediaKind::Image => {
                let neighbors = self.neighbor_image_paths(idx);
                self.image_loader.request(&new_path, &neighbors);
            }
            MediaKind::Video => {
                let mixer = self.audio_sink.as_ref().map(|s| s.mixer().clone());
                let mut vp = VideoPlayer::new(&new_path, mixer, true);
                vp.volume = self.video_volume;
                vp.muted = self.video_muted;
                vp.looping = self.video_loop && !self.slideshow;
                vp.speed = self.video_speed;
                self.video_player = Some(vp);

                // Prefetch neighboring images even when currently viewing a video.
                let neighbors = self.neighbor_image_paths(idx);
                if let Some((first, rest)) = neighbors.split_first() {
                    self.image_loader.request(first, rest);
                }
            }
        }

        self.update_title(ctx);
        ctx.request_repaint();
    }

    fn neighbor_image_paths(&self, center: usize) -> Vec<PathBuf> {
        let len = self.filtered_indices.len();
        if len <= 1 {
            return Vec::new();
        }
        let offsets: [isize; 3] = [1, -1, 2];
        let mut out = Vec::new();
        for off in offsets {
            let i = ((center as isize + off).rem_euclid(len as isize)) as usize;
            let item = &self.all_items[self.filtered_indices[i]];
            if item.is_image() && !out.contains(&item.path) {
                out.push(item.path.clone());
            }
        }
        out
    }

    fn step_prev(&mut self, ctx: &egui::Context) {
        let len = self.filtered_indices.len();
        if len == 0 {
            return;
        }
        let next = match self.selected_idx {
            Some(0) | None => len - 1,
            Some(i) => i - 1,
        };
        self.select_index(next, ctx, false);
    }

    fn step_next(&mut self, ctx: &egui::Context) {
        let len = self.filtered_indices.len();
        if len == 0 {
            return;
        }
        let next = match self.selected_idx {
            None => 0,
            Some(i) => (i + 1) % len,
        };
        self.select_index(next, ctx, false);
    }

    fn go_first(&mut self, ctx: &egui::Context) {
        if !self.filtered_indices.is_empty() {
            self.select_index(0, ctx, false);
        }
    }

    fn go_last(&mut self, ctx: &egui::Context) {
        let len = self.filtered_indices.len();
        if len > 0 {
            self.select_index(len - 1, ctx, false);
        }
    }

    fn update_title(&mut self, ctx: &egui::Context) {
        let new_title = match (self.selected_idx, self.current_item()) {
            (Some(i), Some(item)) => format!(
                "LumenView — {} ({}/{})",
                item.name,
                i + 1,
                self.filtered_indices.len()
            ),
            _ => match &self.current_dir {
                Some(dir) => format!("LumenView — {}", dir.display()),
                None => String::from("LumenView"),
            },
        };
        if new_title != self.last_title {
            self.last_title = new_title.clone();
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(new_title));
        }
    }

    fn toggle_fullscreen(&mut self, ctx: &egui::Context) {
        self.fullscreen = !self.fullscreen;
        ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(self.fullscreen));
    }

    fn open_folder_dialog(&mut self, ctx: &egui::Context) {
        let mut dlg = rfd::FileDialog::new();
        if let Some(dir) = &self.current_dir {
            dlg = dlg.set_directory(dir);
        }
        if let Some(folder) = dlg.pick_folder() {
            self.open_path(folder, ctx);
        }
    }

    fn open_file_dialog(&mut self, ctx: &egui::Context) {
        let mut exts = Vec::with_capacity(IMAGE_EXTENSIONS.len() + VIDEO_EXTENSIONS.len());
        exts.extend_from_slice(IMAGE_EXTENSIONS);
        exts.extend_from_slice(VIDEO_EXTENSIONS);
        let mut dlg = rfd::FileDialog::new().add_filter("Imágenes y vídeos", &exts);
        if let Some(dir) = &self.current_dir {
            dlg = dlg.set_directory(dir);
        }
        if let Some(file) = dlg.pick_file() {
            self.open_path(file, ctx);
        }
    }

    fn request_delete_current(&mut self, ctx: &egui::Context) {
        let Some(item) = self.current_item().cloned() else {
            return;
        };
        if self.skip_delete_confirm {
            self.perform_delete(item, ctx);
        } else {
            self.pending_delete = Some(item);
        }
    }

    fn perform_delete(&mut self, item: MediaItem, ctx: &egui::Context) {
        // Release active handles to the file before sending it to the Recycle Bin.
        let deleting_active_video = self
            .video_player
            .as_ref()
            .map(|vp| paths_equal(&vp.path, &item.path))
            .unwrap_or(false);
        if deleting_active_video {
            self.stop_video();
        }
        self.image_loader.forget(&item.path);
        self.thumbnails.forget(&item.path);

        if let Err(e) = trash::delete(&item.path) {
            self.show_toast(format!("No se pudo mover a la papelera: {e}"));
            return;
        }

        let prev_filtered_idx = self.selected_idx.unwrap_or(0);
        self.all_items.retain(|it| !paths_equal(&it.path, &item.path));
        self.filtered_indices = filter_indices(&self.all_items, self.filter, &self.search_query);

        if self.filtered_indices.is_empty() {
            self.selected_idx = None;
            self.stop_video();
            self.jump_input.clear();
            self.update_title(ctx);
        } else {
            let next_idx = prev_filtered_idx.min(self.filtered_indices.len() - 1);
            self.select_index(next_idx, ctx, true);
        }
        self.show_toast(format!("Movido a la Papelera: {}", item.name));
    }

    fn current_content_size(&self) -> Option<Vec2> {
        let item = self.current_item()?;
        match item.kind {
            MediaKind::Image => self
                .image_loader
                .get(&item.path)
                .map(|img| vec2(img.size[0] as f32, img.size[1] as f32)),
            MediaKind::Video => self
                .video_player
                .as_ref()
                .and_then(|vp| vp.frame_size()),
        }
    }

    fn current_allow_upscale(&self) -> bool {
        self.current_item().map(|i| i.is_video()).unwrap_or(false)
    }

    fn zoom_step(&mut self, factor: f32, ppp: f32) {
        let Some(content) = self.current_content_size() else {
            return;
        };
        let allow = self.current_allow_upscale();
        let cur = self
            .viewport
            .physical_scale(content, self.last_canvas_size, allow, ppp);
        self.viewport
            .set_physical_zoom(cur * factor, content, self.last_canvas_size, allow, ppp);
    }

    fn set_actual_size(&mut self, ppp: f32) {
        if let Some(content) = self.current_content_size() {
            self.viewport.set_physical_zoom(
                1.0,
                content,
                self.last_canvas_size,
                self.current_allow_upscale(),
                ppp,
            );
        }
    }

    fn commit_jump(&mut self, ctx: &egui::Context) {
        if self.filtered_indices.is_empty() {
            return;
        }
        if let Ok(n) = self.jump_input.trim().parse::<usize>() {
            if n >= 1 {
                let target = (n - 1).min(self.filtered_indices.len() - 1);
                self.select_index(target, ctx, false);
                return;
            }
        }
        if let Some(idx) = self.selected_idx {
            self.jump_input = (idx + 1).to_string();
        }
    }

    fn handle_drag_and_drop(&mut self, ctx: &egui::Context) {
        let dropped: Option<PathBuf> =
            ctx.input(|i| i.raw.dropped_files.first().map(|f| f.path().to_path_buf()));
        if let Some(path) = dropped {
            self.open_path(path, ctx);
        }
    }

    fn handle_shortcuts(&mut self, ctx: &egui::Context) {
        if ctx.input(|i| i.key_pressed(Key::Escape)) {
            if self.pending_delete.is_some() {
                self.pending_delete = None;
                return;
            }
            if self.show_help {
                self.show_help = false;
                return;
            }
            if self.fullscreen {
                self.toggle_fullscreen(ctx);
                return;
            }
            if self.view_mode == ViewMode::Gallery {
                self.view_mode = ViewMode::Viewer;
                return;
            }
        }

        if ctx.input(|i| i.modifiers.ctrl && i.key_pressed(Key::G)) {
            self.focus_jump_next = true;
            return;
        }

        if self.pending_delete.is_some() || ctx.egui_wants_keyboard_input() {
            return;
        }

        let (
            prev,
            next,
            first,
            last,
            space,
            zoom_in,
            zoom_out,
            fit,
            one_to_one,
            rot_cw,
            rot_ccw,
            toggle_gallery,
            toggle_strip,
            toggle_info,
            toggle_fs,
            toggle_slide,
            toggle_mute,
            toggle_loop,
            del,
            help,
            step_back,
            step_fwd,
            toggle_filter,
        ) = ctx.input(|i| {
            let shift = i.modifiers.shift;
            (
                i.key_pressed(Key::ArrowLeft) || i.key_pressed(Key::A),
                i.key_pressed(Key::ArrowRight) || i.key_pressed(Key::D),
                i.key_pressed(Key::Home),
                i.key_pressed(Key::End),
                i.key_pressed(Key::Space),
                i.key_pressed(Key::Plus) || i.key_pressed(Key::Equals),
                i.key_pressed(Key::Minus),
                i.key_pressed(Key::Num0),
                i.key_pressed(Key::Num1),
                !shift && i.key_pressed(Key::R),
                shift && i.key_pressed(Key::R),
                !i.modifiers.ctrl && i.key_pressed(Key::G),
                i.key_pressed(Key::T),
                i.key_pressed(Key::I),
                i.key_pressed(Key::F) || i.key_pressed(Key::F11),
                i.key_pressed(Key::S),
                i.key_pressed(Key::M),
                i.key_pressed(Key::L),
                i.key_pressed(Key::Delete),
                i.key_pressed(Key::Questionmark) || i.key_pressed(Key::H),
                i.key_pressed(Key::Comma),
                i.key_pressed(Key::Period),
                i.key_pressed(Key::N),
            )
        });

        if help {
            self.show_help = !self.show_help;
        }
        if toggle_fs {
            self.toggle_fullscreen(ctx);
        }
        if toggle_gallery {
            self.view_mode = match self.view_mode {
                ViewMode::Viewer => ViewMode::Gallery,
                ViewMode::Gallery => ViewMode::Viewer,
            };
        }
        if toggle_strip {
            self.show_filmstrip = !self.show_filmstrip;
        }
        if toggle_info {
            self.show_info = !self.show_info;
        }
        if toggle_slide {
            self.slideshow = !self.slideshow;
            self.slideshow_tick = Instant::now();
            if let Some(vp) = &mut self.video_player {
                vp.looping = self.video_loop && !self.slideshow;
            }
        }
        if del {
            self.request_delete_current(ctx);
        }

        if self.view_mode == ViewMode::Viewer {
            let ppp = ctx.pixels_per_point();
            if prev {
                self.step_prev(ctx);
            } else if next {
                self.step_next(ctx);
            } else if first {
                self.go_first(ctx);
            } else if last {
                self.go_last(ctx);
            }

            if space {
                if let Some(vp) = &mut self.video_player {
                    vp.toggle_play();
                } else {
                    self.step_next(ctx);
                }
            }
            if zoom_in {
                self.zoom_step(1.25, ppp);
            }
            if zoom_out {
                self.zoom_step(0.8, ppp);
            }
            if fit {
                self.viewport.reset();
            }
            if one_to_one {
                self.set_actual_size(ppp);
            }
            if toggle_filter {
                self.filter_mode = match self.filter_mode {
                    FilterMode::SharpLanczos => FilterMode::PixelNearest,
                    FilterMode::PixelNearest => FilterMode::SharpLanczos,
                };
                self.show_toast(format!("Filtro: {}", self.filter_mode.description()));
            }
            if rot_cw {
                self.viewport.rotate_cw();
            }
            if rot_ccw {
                self.viewport.rotate_ccw();
            }
            if toggle_mute {
                self.video_muted = !self.video_muted;
                if let Some(vp) = &mut self.video_player {
                    vp.muted = self.video_muted;
                    vp.set_volume(self.video_volume);
                }
            }
            if toggle_loop {
                self.video_loop = !self.video_loop;
                if let Some(vp) = &mut self.video_player {
                    vp.looping = self.video_loop && !self.slideshow;
                }
            }
            if step_back {
                if let Some(vp) = &mut self.video_player {
                    vp.step_backward();
                }
            }
            if step_fwd {
                if let Some(vp) = &mut self.video_player {
                    vp.step_forward(ctx);
                }
            }
        }
    }

    fn tick_slideshow(&mut self, ctx: &egui::Context) {
        if !self.slideshow || self.filtered_indices.len() <= 1 || self.view_mode != ViewMode::Viewer {
            return;
        }
        if let Some(vp) = &self.video_player {
            if vp.is_finished() {
                self.step_next(ctx);
            }
            return;
        }
        let interval = Duration::from_secs(self.slideshow_secs);
        let elapsed = self.slideshow_tick.elapsed();
        if elapsed >= interval {
            self.step_next(ctx);
        } else {
            ctx.request_repaint_after(interval - elapsed);
        }
    }

    fn render_top_bar(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        egui::Panel::top("top_bar")
            .frame(theme::bar_frame())
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    if ui.button("Carpeta").on_hover_text("Abrir carpeta").clicked() {
                        self.open_folder_dialog(ctx);
                    }
                    if ui.button("Archivo").on_hover_text("Abrir imagen o vídeo").clicked() {
                        self.open_file_dialog(ctx);
                    }
                    if ui
                        .checkbox(&mut self.recursive, "Subcarpetas")
                        .on_hover_text("Incluir subcarpetas al escanear")
                        .changed()
                    {
                        if let Some(dir) = self.current_dir.clone() {
                            let keep = self.current_item().map(|i| i.path.clone());
                            self.start_scan(dir, keep, ctx);
                        }
                    }

                    ui.separator();

                    let gallery_active = self.view_mode == ViewMode::Gallery;
                    if ui
                        .selectable_label(!gallery_active, "Visor")
                        .on_hover_text("Modo visor (G)")
                        .clicked()
                    {
                        self.view_mode = ViewMode::Viewer;
                    }
                    if ui
                        .selectable_label(gallery_active, "Galería")
                        .on_hover_text("Cuadrícula virtualizada (G)")
                        .clicked()
                    {
                        self.view_mode = ViewMode::Gallery;
                    }

                    ui.separator();

                    for f in Filter::ALL {
                        if ui.selectable_label(self.filter == f, f.label()).clicked()
                            && self.filter != f
                        {
                            self.filter = f;
                            let keep = self.current_item().map(|i| i.path.clone());
                            self.rebuild_filtered(keep.as_deref(), ctx);
                        }
                    }

                    let search_resp = ui.add(
                        egui::TextEdit::singleline(&mut self.search_query)
                            .desired_width(120.0)
                            .hint_text("Buscar..."),
                    );
                    if search_resp.changed() {
                        let keep = self.current_item().map(|i| i.path.clone());
                        self.rebuild_filtered(keep.as_deref(), ctx);
                    }
                    if !self.search_query.is_empty() && ui.button("×").on_hover_text("Limpiar búsqueda").clicked() {
                        self.search_query.clear();
                        let keep = self.current_item().map(|i| i.path.clone());
                        self.rebuild_filtered(keep.as_deref(), ctx);
                    }

                    egui::ComboBox::from_id_salt("sort_key")
                        .width(86.0)
                        .selected_text(self.sort_key.label())
                        .show_ui(ui, |ui| {
                            for k in SortKey::ALL {
                                if ui.selectable_value(&mut self.sort_key, k, k.label()).clicked() {
                                    self.resort_items(ctx);
                                }
                            }
                        });

                    let dir_label = if self.sort_asc { "Asc" } else { "Desc" };
                    if ui
                        .button(dir_label)
                        .on_hover_text("Cambiar sentido de orden")
                        .clicked()
                    {
                        self.sort_asc = !self.sort_asc;
                        self.resort_items(ctx);
                    }

                    ui.separator();

                    // Quick Jump (#N / Total + slider)
                    let total = self.filtered_indices.len();
                    ui.label(RichText::new("#").color(theme::TEXT_MUTED));
                    let jump_resp = ui.add_enabled(
                        total > 0,
                        egui::TextEdit::singleline(&mut self.jump_input)
                            .id(Id::unique("quick_jump_input"))
                            .desired_width(48.0),
                    );
                    if self.focus_jump_next {
                        jump_resp.request_focus();
                        self.focus_jump_next = false;
                    }
                    if jump_resp.lost_focus() && ctx.input(|i| i.key_pressed(Key::Enter)) {
                        self.commit_jump(ctx);
                    }
                    ui.label(RichText::new(format!("/ {total}")).color(theme::TEXT_MUTED));

                    if total > 1 {
                        let mut one_based = self.selected_idx.unwrap_or(0) + 1;
                        let slider = ui.add(
                            egui::Slider::new(&mut one_based, 1..=total)
                                .show_value(false)
                                .clamping(egui::SliderClamping::Always),
                        );
                        if slider.changed() {
                            self.select_index(one_based - 1, ctx, false);
                        }
                    }

                    if self.view_mode == ViewMode::Viewer && total > 0 {
                        let ppp = ctx.pixels_per_point();
                        ui.separator();
                        if ui.button("↺").on_hover_text("Rotar 90° izq (Shift+R)").clicked() {
                            self.viewport.rotate_ccw();
                        }
                        if ui.button("↻").on_hover_text("Rotar 90° der (R)").clicked() {
                            self.viewport.rotate_cw();
                        }
                        if ui.button("−").on_hover_text("Alejar (-)").clicked() {
                            self.zoom_step(0.8, ppp);
                        }
                        let zoom_label = match (self.viewport.mode, self.current_content_size()) {
                            (ZoomMode::Fit, _) => "Ajustar".to_string(),
                            (ZoomMode::Custom(_), Some(c)) => {
                                let ps = self.viewport.physical_scale(
                                    c,
                                    self.last_canvas_size,
                                    self.current_allow_upscale(),
                                    ppp,
                                );
                                format!("{}%", (ps * 100.0).round() as i32)
                            }
                            (ZoomMode::Custom(s), None) => {
                                format!("{}%", (s * ppp * 100.0).round() as i32)
                            }
                        };
                        if ui
                            .button(zoom_label)
                            .on_hover_text("Restablecer ajuste a ventana (0)")
                            .clicked()
                        {
                            self.viewport.reset();
                        }
                        if ui.button("+").on_hover_text("Acercar (+)").clicked() {
                            self.zoom_step(1.25, ppp);
                        }
                        if ui.button("1:1").on_hover_text("Píxeles exactos 1:1 (1)").clicked() {
                            self.set_actual_size(ppp);
                        }
                        if ui
                            .selectable_label(
                                self.filter_mode == FilterMode::SharpLanczos,
                                self.filter_mode.label(),
                            )
                            .on_hover_text(format!("{} (N)", self.filter_mode.description()))
                            .clicked()
                        {
                            self.filter_mode = match self.filter_mode {
                                FilterMode::SharpLanczos => FilterMode::PixelNearest,
                                FilterMode::PixelNearest => FilterMode::SharpLanczos,
                            };
                        }
                    }

                    ui.separator();

                    if ui
                        .selectable_label(self.slideshow, "Auto")
                        .on_hover_text("Presentación automática (S)")
                        .clicked()
                    {
                        self.slideshow = !self.slideshow;
                        self.slideshow_tick = Instant::now();
                        if let Some(vp) = &mut self.video_player {
                            vp.looping = self.video_loop && !self.slideshow;
                        }
                    }
                    if self.slideshow {
                        egui::ComboBox::from_id_salt("slide_secs")
                            .width(54.0)
                            .selected_text(format!("{}s", self.slideshow_secs))
                            .show_ui(ui, |ui| {
                                for s in SLIDESHOW_INTERVALS {
                                    ui.selectable_value(&mut self.slideshow_secs, s, format!("{s}s"));
                                }
                            });
                    }

                    if self.view_mode == ViewMode::Viewer
                        && ui
                            .selectable_label(self.show_filmstrip, "Tira")
                            .on_hover_text("Tira de miniaturas (T)")
                            .clicked()
                    {
                        self.show_filmstrip = !self.show_filmstrip;
                    }
                    if ui
                        .selectable_label(self.show_info, "Info")
                        .on_hover_text("Panel de detalles y EXIF (I)")
                        .clicked()
                    {
                        self.show_info = !self.show_info;
                    }
                    if ui
                        .add_enabled(self.current_item().is_some(), egui::Button::new("Papelera"))
                        .on_hover_text("Mover a la Papelera (Supr)")
                        .clicked()
                    {
                        self.request_delete_current(ctx);
                    }
                    if ui
                        .selectable_label(self.fullscreen, "Pantalla")
                        .on_hover_text("Pantalla completa (F / F11)")
                        .clicked()
                    {
                        self.toggle_fullscreen(ctx);
                    }
                    if ui.button("?").on_hover_text("Atajos de teclado (?)").clicked() {
                        self.show_help = !self.show_help;
                    }
                });
            });
    }

    fn render_filmstrip(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        if self.view_mode != ViewMode::Viewer
            || !self.show_filmstrip
            || self.filtered_indices.is_empty()
        {
            return;
        }

        let total = self.filtered_indices.len();
        let selected = self.selected_idx;

        egui::Panel::bottom("filmstrip")
            .frame(theme::bar_frame())
            .resizable(false)
            .exact_size(FILMSTRIP_HEIGHT)
            .show(ui, |ui| {
                ScrollArea::horizontal()
                    .auto_shrink([false, false])
                    .show_viewport(ui, |ui, viewport_rect| {
                        let total_w = (total as f32 * FILMSTRIP_SLOT_W).max(ui.available_width());
                        let slot_h = 84.0;
                        let (strip_rect, _) =
                            ui.allocate_exact_size(vec2(total_w, slot_h), Sense::hover());

                        if self.filmstrip_scroll_to_selected {
                            if let Some(sel) = selected {
                                let target = Rect::from_min_size(
                                    pos2(
                                        strip_rect.min.x + sel as f32 * FILMSTRIP_SLOT_W,
                                        strip_rect.min.y,
                                    ),
                                    vec2(FILMSTRIP_SLOT_W, slot_h),
                                );
                                ui.scroll_to_rect(target, Some(Align::Center));
                            }
                            self.filmstrip_scroll_to_selected = false;
                        }

                        let start = ((viewport_rect.min.x / FILMSTRIP_SLOT_W).floor() as isize - 3)
                            .max(0) as usize;
                        let end = ((viewport_rect.max.x / FILMSTRIP_SLOT_W).ceil() as usize + 4)
                            .min(total);

                        let mut clicked_idx: Option<usize> = None;
                        let painter = ui.painter();

                        for idx in start..end {
                            let raw_idx = self.filtered_indices[idx];
                            let slot_rect = Rect::from_min_size(
                                pos2(
                                    strip_rect.min.x + idx as f32 * FILMSTRIP_SLOT_W + 4.0,
                                    strip_rect.min.y + 4.0,
                                ),
                                vec2(FILMSTRIP_SLOT_W - 8.0, slot_h - 8.0),
                            );
                            let resp = ui.interact(
                                slot_rect,
                                ui.scope_id().with(("film", idx)),
                                Sense::click(),
                            );
                            if resp.clicked() {
                                clicked_idx = Some(idx);
                            }

                            let is_sel = selected == Some(idx);
                            let bg = if is_sel {
                                theme::ACCENT_SOFT
                            } else if resp.hovered() {
                                theme::BG_SURFACE_HOVER
                            } else {
                                theme::BG_SURFACE
                            };
                            let border = if is_sel {
                                Stroke::new(2.0, theme::ACCENT)
                            } else {
                                Stroke::new(1.0, theme::BORDER_SUBTLE)
                            };
                            painter.rect(
                                slot_rect,
                                CornerRadius::same(6),
                                bg,
                                border,
                                StrokeKind::Inside,
                            );

                            let item = &self.all_items[raw_idx];
                            let thumb_rect = slot_rect.shrink(4.0);
                            if let Some(tex) = self.thumbnails.get(item) {
                                paint_contained_tex(painter, &tex, thumb_rect);
                            } else {
                                let label = if item.is_video() { "VID" } else { "..." };
                                painter.text(
                                    thumb_rect.center(),
                                    Align2::CENTER_CENTER,
                                    label,
                                    FontId::proportional(11.0),
                                    theme::TEXT_MUTED,
                                );
                            }

                            if item.is_video() {
                                let badge_c = pos2(thumb_rect.right() - 10.0, thumb_rect.bottom() - 10.0);
                                painter.circle_filled(badge_c, 8.5, Color32::from_black_alpha(180));
                                theme::paint_play_icon(painter, badge_c, 4.8, Color32::WHITE);
                            }

                            if resp.hovered() {
                                resp.on_hover_text(&item.name);
                            }
                        }

                        if let Some(idx) = clicked_idx {
                            self.select_index(idx, ctx, false);
                        }
                    });
            });
    }

    fn render_info_drawer(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        if !self.show_info {
            return;
        }
        egui::Panel::right("info_drawer")
            .frame(theme::bar_frame())
            .resizable(true)
            .default_size(290.0)
            .min_size(230.0)
            .max_size(420.0)
            .show(ui, |ui| {
                ui.heading("Detalles del archivo");
                ui.separator();
                let Some(item) = self.current_item().cloned() else {
                    ui.label(RichText::new("Ningún archivo seleccionado").color(theme::TEXT_MUTED));
                    return;
                };
                let idx_display = self.selected_idx.map(|i| i + 1).unwrap_or(0);
                let total = self.filtered_indices.len();

                ScrollArea::vertical().show(ui, |ui| {
                    ui.label(RichText::new(&item.name).strong());
                    ui.add_space(6.0);

                    egui::Grid::new("info_grid")
                        .num_columns(2)
                        .spacing([10.0, 6.0])
                        .show(ui, |ui| {
                            info_row(ui, "Posición", &format!("#{idx_display} de {total}"));
                            info_row(
                                ui,
                                "Tipo",
                                &format!(
                                    "{} (.{})",
                                    if item.is_video() { "Vídeo" } else { "Imagen" },
                                    item.ext.to_uppercase()
                                ),
                            );
                            info_row(ui, "Tamaño", &format_size(item.size));
                            if let Some(mtime) = item.modified {
                                let dt: DateTime<Local> = mtime.into();
                                info_row(ui, "Modificado", &dt.format("%Y-%m-%d %H:%M:%S").to_string());
                            }

                            if item.is_image() {
                                if let Some(img) = self.image_loader.get(&item.path) {
                                    let [w, h] = img.original_size;
                                    info_row(ui, "Resolución", &format!("{w} × {h} px"));
                                    info_row(
                                        ui,
                                        "Color ICC",
                                        if img.icc_converted {
                                            "Convertido a sRGB"
                                        } else {
                                            "sRGB directo"
                                        },
                                    );
                                    info_row(ui, "Escalado GPU", self.filter_mode.description());
                                    if img.is_animated() {
                                        info_row(
                                            ui,
                                            "Animación",
                                            &format!(
                                                "{} fotogramas ({:.1} s)",
                                                img.frames.len(),
                                                img.total_duration.as_secs_f64()
                                            ),
                                        );
                                    }
                                    if img.via_ffmpeg {
                                        info_row(ui, "Decodificador", "FFmpeg local");
                                    }
                                }
                            } else if let Some(vp) = &self.video_player {
                                if let Some(vi) = &vp.info {
                                    info_row(ui, "Resolución", &format!("{} × {} px", vi.width, vi.height));
                                    let [ow, oh] = vp.out_dimensions();
                                    if ow > 0 && (ow != vi.width || oh != vi.height) {
                                        info_row(ui, "Salida vídeo", &format!("{ow} × {oh} px"));
                                    }
                                    info_row(ui, "Duración", &format_time(vi.duration));
                                    info_row(ui, "FPS", &format!("{:.2}", vi.fps));
                                    info_row(ui, "Códec vídeo", &vi.video_codec);
                                    info_row(
                                        ui,
                                        "Píxel / Pipeline",
                                        &format!("{} -> {}", vi.pix_fmt, vi.decode_format.label()),
                                    );
                                    let color_desc = if vi.is_hdr {
                                        "HDR -> BT.709 (Hable)"
                                    } else {
                                        vi.matrix.label()
                                    };
                                    info_row(
                                        ui,
                                        "Colorimetría",
                                        &format!("{color_desc} · {}", vi.range.label()),
                                    );
                                    info_row(
                                        ui,
                                        "Audio",
                                        vi.audio_codec.as_deref().unwrap_or("Sin pista de audio"),
                                    );
                                    if !vi.format_name.is_empty() {
                                        info_row(ui, "Formato", &vi.format_name);
                                    }
                                    if let Some(br) = vi.bit_rate {
                                        info_row(ui, "Bitrate", &format!("{} kbps", br / 1000));
                                    }
                                }
                            }
                        });

                    if item.is_image() {
                        let need_read = self
                            .exif_cache
                            .as_ref()
                            .map(|(p, _)| !paths_equal(p, &item.path))
                            .unwrap_or(true);
                        if need_read {
                            self.exif_cache =
                                Some((item.path.clone(), exif_info::read_exif(&item.path)));
                        }
                        if let Some((_, fields)) = &self.exif_cache {
                            if !fields.is_empty() {
                                ui.add_space(10.0);
                                ui.separator();
                                ui.label(RichText::new("Metadatos EXIF").strong());
                                ui.add_space(4.0);
                                egui::Grid::new("exif_grid")
                                    .num_columns(2)
                                    .spacing([10.0, 5.0])
                                    .show(ui, |ui| {
                                        for (k, v) in fields {
                                            info_row(ui, k, v);
                                        }
                                    });
                            }
                        }
                    }

                    ui.add_space(10.0);
                    ui.separator();
                    ui.label(RichText::new("Ruta completa").color(theme::TEXT_MUTED).small());
                    ui.label(RichText::new(item.path.to_string_lossy().as_ref()).small());
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if ui.button("Copiar ruta").clicked() {
                            ctx.copy_text(item.path.to_string_lossy().into_owned());
                            self.show_toast("Ruta copiada al portapapeles");
                        }
                        if ui.button("Abrir en Explorador").clicked() {
                            let arg = format!("/select,{}", item.path.display());
                            let _ = Command::new("explorer").arg(arg).spawn();
                        }
                    });
                });
            });
    }

    fn render_central(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        egui::CentralPanel::default()
            .frame(theme::canvas_frame())
            .show(ui, |ui| match self.view_mode {
                ViewMode::Viewer => self.render_viewer(ui, ctx),
                ViewMode::Gallery => self.render_gallery(ui, ctx),
            });
    }

    fn render_viewer(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let canvas_rect = ui.available_rect_before_wrap();
        self.last_canvas_size = canvas_rect.size();

        if self.filtered_indices.is_empty() {
            self.render_empty_state(ui, ctx, canvas_rect);
            return;
        }

        let item = match self.current_item() {
            Some(i) => i.clone(),
            None => return,
        };

        let canvas_resp = ui.interact(
            canvas_rect,
            ui.scope_id().with("viewer_canvas"),
            Sense::click_and_drag(),
        );

        let show_arrows = self.filtered_indices.len() > 1;
        let arrow_size = vec2(48.0, 88.0);
        let left_arrow_rect = Rect::from_center_size(
            pos2(canvas_rect.left() + 34.0, canvas_rect.center().y),
            arrow_size,
        );
        let right_arrow_rect = Rect::from_center_size(
            pos2(canvas_rect.right() - 34.0, canvas_rect.center().y),
            arrow_size,
        );

        enum ActiveMedia {
            Image {
                frame_id: u64,
                image: Arc<RgbaImage>,
                size: Vec2,
            },
            Video {
                frame: VideoFrame,
                size: Vec2,
            },
        }

        // Determine active media + content dimensions.
        let mut active_media: Option<ActiveMedia> = None;
        let mut status_msg: Option<(String, bool)> = None;

        match item.kind {
            MediaKind::Image => {
                if let Some(loaded) = self.image_loader.get(&item.path) {
                    let (f_idx, wait) = loaded.frame_at(self.anim_started.elapsed());
                    if loaded.is_animated() && wait < Duration::MAX {
                        ctx.request_repaint_after(wait.min(Duration::from_millis(50)));
                    }
                    let content = vec2(loaded.size[0] as f32, loaded.size[1] as f32);
                    active_media = Some(ActiveMedia::Image {
                        frame_id: loaded.frame_ids[f_idx],
                        image: loaded.frames[f_idx].clone(),
                        size: content,
                    });
                } else if let Some(err) = self.image_loader.error(&item.path) {
                    status_msg = Some((format!("No se pudo abrir la imagen:\n{err}"), true));
                } else {
                    status_msg = Some(("Cargando imagen...".into(), false));
                    ctx.request_repaint_after(Duration::from_millis(16));
                }
            }
            MediaKind::Video => {
                if let Some(vp) = &self.video_player {
                    if let (Some(frame), Some(sz)) = (vp.current_frame(), vp.frame_size()) {
                        active_media = Some(ActiveMedia::Video {
                            frame: frame.clone(),
                            size: sz,
                        });
                    } else if let Some(err) = &vp.error {
                        status_msg = Some((format!("No se pudo reproducir el vídeo:\n{err}"), true));
                    } else {
                        status_msg = Some(("Abriendo vídeo...".into(), false));
                    }
                }
            }
        }

        // Canvas Zoom, Pan & Double-Click interaction (physical-pixel accurate)
        let ppp = ctx.pixels_per_point();
        let allow_upscale = item.is_video();
        if let Some(media) = active_media {
            let content = match &media {
                ActiveMedia::Image { size, .. } | ActiveMedia::Video { size, .. } => *size,
            };
            self.viewport
                .clamp_pan(content, canvas_rect.size(), allow_upscale, ppp);

            if canvas_resp.hovered() {
                let (scroll_y, zoom_pinch, pointer_pos) = ctx.input(|i| {
                    (
                        i.smooth_scroll_delta.y,
                        i.zoom_delta(),
                        i.pointer.hover_pos(),
                    )
                });
                let anchor = pointer_pos
                    .map(|p| p - canvas_rect.center())
                    .unwrap_or(Vec2::ZERO);

                if (zoom_pinch - 1.0).abs() > 0.001 {
                    self.viewport.zoom_at(
                        zoom_pinch,
                        anchor,
                        content,
                        canvas_rect.size(),
                        allow_upscale,
                        ppp,
                    );
                } else if scroll_y.abs() > 0.1 {
                    let factor = 1.0018_f32.powf(scroll_y).clamp(0.5, 2.0);
                    self.viewport.zoom_at(
                        factor,
                        anchor,
                        content,
                        canvas_rect.size(),
                        allow_upscale,
                        ppp,
                    );
                }
            }

            if canvas_resp.dragged_by(PointerButton::Primary) {
                self.viewport.pan_by(
                    canvas_resp.drag_delta(),
                    content,
                    canvas_rect.size(),
                    allow_upscale,
                    ppp,
                );
                ctx.set_cursor_icon(CursorIcon::Grabbing);
            } else if canvas_resp.hovered() && !self.viewport.is_fit() {
                let disp =
                    self.viewport
                        .display_rect(content, canvas_rect, allow_upscale, ppp);
                if disp.width() > canvas_rect.width() + 1.0
                    || disp.height() > canvas_rect.height() + 1.0
                {
                    ctx.set_cursor_icon(CursorIcon::Grab);
                }
            }

            if canvas_resp.double_clicked() {
                if self.viewport.is_fit() {
                    let anchor = ctx
                        .input(|i| i.pointer.hover_pos())
                        .map(|p| p - canvas_rect.center())
                        .unwrap_or(Vec2::ZERO);
                    let cur_phys = self.viewport.physical_scale(
                        content,
                        canvas_rect.size(),
                        allow_upscale,
                        ppp,
                    );
                    let target = (2.0 / cur_phys).max(1.25);
                    self.viewport.zoom_at(
                        target,
                        anchor,
                        content,
                        canvas_rect.size(),
                        allow_upscale,
                        ppp,
                    );
                } else {
                    self.viewport.reset();
                }
            }

            let quad = self
                .viewport
                .quad_snapped(content, canvas_rect, allow_upscale, ppp);
            let phys_scale =
                self.viewport
                    .physical_scale(content, canvas_rect.size(), allow_upscale, ppp);

            if let Some(renderer) = &self.gl_renderer {
                let renderer = renderer.clone();
                let filter = self.filter_mode;
                let bg_linear = bg_canvas_linear();
                let painter = ui.painter_at(canvas_rect);
                let cb = egui::PaintCallback {
                    rect: canvas_rect,
                    callback: Arc::new(eframe::egui_glow::CallbackFn::new(move |info, gl_painter| {
                        let mut r = renderer.lock().unwrap_or_else(|e| e.into_inner());
                        match &media {
                            ActiveMedia::Image {
                                frame_id, image, ..
                            } => {
                                r.draw_image(
                                    gl_painter.gl(),
                                    &info,
                                    quad,
                                    phys_scale,
                                    filter,
                                    bg_linear,
                                    *frame_id,
                                    image,
                                );
                            }
                            ActiveMedia::Video { frame, .. } => {
                                r.draw_video_frame(
                                    gl_painter.gl(),
                                    &info,
                                    quad,
                                    phys_scale,
                                    filter,
                                    bg_linear,
                                    frame,
                                );
                            }
                        }
                    })),
                };
                painter.add(cb);
            } else if let ActiveMedia::Image {
                frame_id, image, ..
            } = &media
            {
                let tex_id = self.ensure_fallback_image_tex(ctx, *frame_id, image);
                let painter = ui.painter_at(canvas_rect);
                theme::paint_rotated_texture(&painter, tex_id, quad, Color32::WHITE);
            } else if let ActiveMedia::Video { frame, .. } = &media {
                if frame.format == FrameFormat::Rgba {
                    let rgba = RgbaImage::from_raw(
                        frame.width,
                        frame.height,
                        frame.data.as_ref().clone(),
                    );
                    if let Some(img) = rgba {
                        let tex_id = self.ensure_fallback_image_tex(ctx, frame.seq, &img);
                        let painter = ui.painter_at(canvas_rect);
                        theme::paint_rotated_texture(&painter, tex_id, quad, Color32::WHITE);
                    }
                }
            }
        } else if let Some((msg, is_err)) = status_msg {
            let color = if is_err { theme::DANGER } else { theme::TEXT_MUTED };
            ui.painter_at(canvas_rect).text(
                canvas_rect.center(),
                Align2::CENTER_CENTER,
                msg,
                FontId::proportional(15.0),
                color,
            );
        }

        // Paint left/right navigation arrows in floating Middle areas so they always sit above the canvas.
        if show_arrows {
            let mut go_prev = false;
            let mut go_next = false;

            egui::Area::new(Id::unique("nav_arrow_left"))
                .order(Order::Middle)
                .fixed_pos(left_arrow_rect.min)
                .show(ctx, |ui| {
                    let (r, resp) = ui.allocate_exact_size(arrow_size, Sense::click());
                    paint_nav_arrow(ui.painter(), r, false, resp.hovered());
                    if resp.hovered() {
                        ctx.set_cursor_icon(CursorIcon::PointingHand);
                    }
                    if resp.on_hover_text("Anterior (← / A)").clicked() {
                        go_prev = true;
                    }
                });

            egui::Area::new(Id::unique("nav_arrow_right"))
                .order(Order::Middle)
                .fixed_pos(right_arrow_rect.min)
                .show(ctx, |ui| {
                    let (r, resp) = ui.allocate_exact_size(arrow_size, Sense::click());
                    paint_nav_arrow(ui.painter(), r, true, resp.hovered());
                    if resp.hovered() {
                        ctx.set_cursor_icon(CursorIcon::PointingHand);
                    }
                    if resp.on_hover_text("Siguiente (→ / D)").clicked() {
                        go_next = true;
                    }
                });

            if go_prev {
                self.step_prev(ctx);
            } else if go_next {
                self.step_next(ctx);
            }
        }

        // Floating video controls bar
        if item.is_video() {
            self.render_video_controls(ctx, canvas_rect);
        }
    }

    fn render_video_controls(&mut self, ctx: &egui::Context, canvas_rect: Rect) {
        let Some(vp) = &mut self.video_player else {
            return;
        };
        if vp.error.is_some() && !vp.is_ready() {
            return;
        }
        let max_w = (canvas_rect.width() - 32.0).clamp(260.0, 740.0);
        let anchor_pos = pos2(canvas_rect.center().x - max_w * 0.5, canvas_rect.bottom() - 88.0);

        egui::Area::new(Id::unique("video_controls_overlay"))
            .order(Order::Middle)
            .fixed_pos(anchor_pos)
            .show(ctx, |ui| {
                ui.set_width(max_w);
                theme::overlay_pill_frame().show(ui, |ui| {
                    let dur = vp.duration().max(0.01);
                    let pos_now = self.scrub_pos.unwrap_or_else(|| vp.position()).clamp(0.0, dur);

                    // Seek row
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(format_time(pos_now))
                                .monospace()
                                .color(theme::TEXT_PRIMARY),
                        );

                        let mut slider_val = pos_now;
                        let slider_w = (ui.available_width() - 56.0).max(80.0);
                        ui.spacing_mut().slider_width = slider_w;
                        let resp = ui.add(
                            egui::Slider::new(&mut slider_val, 0.0..=dur)
                                .show_value(false)
                                .clamping(egui::SliderClamping::Always),
                        );
                        if resp.drag_started() || resp.dragged() {
                            self.scrub_pos = Some(slider_val);
                        }
                        if resp.drag_stopped() {
                            let target = self.scrub_pos.take().unwrap_or(slider_val);
                            vp.seek(target);
                        } else if resp.clicked() && !resp.dragged() {
                            self.scrub_pos = None;
                            vp.seek(slider_val);
                        }

                        ui.label(
                            RichText::new(format_time(vp.duration()))
                                .monospace()
                                .color(theme::TEXT_MUTED),
                        );
                    });

                    // Buttons row
                    ui.horizontal_wrapped(|ui| {
                        let (play_rect, play_resp) =
                            ui.allocate_exact_size(vec2(32.0, 26.0), Sense::click());
                        let bg = if play_resp.hovered() {
                            theme::BG_SURFACE_HOVER
                        } else {
                            theme::BG_SURFACE
                        };
                        ui.painter().rect(
                            play_rect,
                            CornerRadius::same(6),
                            bg,
                            Stroke::new(1.0, theme::BORDER_SUBTLE),
                            StrokeKind::Inside,
                        );
                        if vp.is_playing() {
                            theme::paint_pause_icon(ui.painter(), play_rect.center(), 7.5, Color32::WHITE);
                        } else {
                            theme::paint_play_icon(ui.painter(), play_rect.center(), 7.0, Color32::WHITE);
                        }
                        if play_resp.on_hover_text("Reproducir / Pausar (Espacio)").clicked() {
                            vp.toggle_play();
                        }

                        if ui.button("-5s").clicked() {
                            vp.skip(-5.0);
                        }
                        if ui.button("+5s").clicked() {
                            vp.skip(5.0);
                        }
                        if ui.button("<|").on_hover_text("Fotograma anterior (,)").clicked() {
                            vp.step_backward();
                        }
                        if ui.button("|>").on_hover_text("Fotograma siguiente (.)").clicked() {
                            vp.step_forward(ctx);
                        }

                        ui.separator();

                        let spd_label = format!("{}x", vp.speed);
                        if ui
                            .button(spd_label)
                            .on_hover_text("Cambiar velocidad")
                            .clicked()
                        {
                            let idx = SPEEDS
                                .iter()
                                .position(|s| (*s - vp.speed).abs() < 0.01)
                                .unwrap_or(1);
                            let next = SPEEDS[(idx + 1) % SPEEDS.len()];
                            self.video_speed = next;
                            vp.set_speed(next);
                        }

                        if ui
                            .selectable_label(self.video_loop, "Bucle")
                            .on_hover_text("Repetir vídeo (L)")
                            .clicked()
                        {
                            self.video_loop = !self.video_loop;
                            vp.looping = self.video_loop && !self.slideshow;
                        }

                        ui.separator();

                        let mute_label = if self.video_muted { "Silencio" } else { "Audio" };
                        if ui
                            .selectable_label(self.video_muted, mute_label)
                            .on_hover_text("Silenciar (M)")
                            .clicked()
                        {
                            self.video_muted = !self.video_muted;
                            vp.muted = self.video_muted;
                            vp.set_volume(self.video_volume);
                        }
                        ui.spacing_mut().slider_width = 76.0;
                        let mut vol = self.video_volume;
                        if ui
                            .add(egui::Slider::new(&mut vol, 0.0..=1.0).show_value(false))
                            .on_hover_text("Volumen")
                            .changed()
                        {
                            self.video_volume = vol;
                            vp.set_volume(vol);
                        }
                    });
                });
            });
    }

    fn render_empty_state(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, rect: Rect) {
        ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
            ui.centered_and_justified(|ui| {
                ui.vertical_centered(|ui| {
                    ui.add_space(40.0);
                    ui.heading(RichText::new("LumenView").size(28.0));
                    ui.add_space(6.0);
                    if self.scanning {
                        ui.label(
                            RichText::new("Escaneando carpeta...")
                                .color(theme::TEXT_MUTED)
                                .size(15.0),
                        );
                    } else if self.current_dir.is_some() && !self.all_items.is_empty() {
                        ui.label(
                            RichText::new("Ningún archivo coincide con el filtro o búsqueda actual.")
                                .color(theme::TEXT_MUTED),
                        );
                        ui.add_space(10.0);
                        if ui.button("Limpiar filtros").clicked() {
                            self.filter = Filter::All;
                            self.search_query.clear();
                            self.rebuild_filtered(None, ctx);
                        }
                    } else if let Some(dir) = &self.current_dir {
                        ui.label(
                            RichText::new(format!(
                                "No se encontraron imágenes ni vídeos en:\n{}",
                                dir.display()
                            ))
                            .color(theme::TEXT_MUTED),
                        );
                        ui.add_space(10.0);
                        if ui.button("Abrir otra carpeta").clicked() {
                            self.open_folder_dialog(ctx);
                        }
                    } else {
                        ui.label(
                            RichText::new("Visor nativo de imágenes y vídeos — 100% offline y privado")
                                .color(theme::TEXT_MUTED),
                        );
                        ui.add_space(14.0);
                        ui.horizontal(|ui| {
                            if ui.button("Abrir carpeta...").clicked() {
                                self.open_folder_dialog(ctx);
                            }
                            if ui.button("Abrir archivo...").clicked() {
                                self.open_file_dialog(ctx);
                            }
                        });
                        ui.add_space(10.0);
                        ui.label(
                            RichText::new("También puedes arrastrar una carpeta o archivo aquí.")
                                .color(theme::TEXT_MUTED)
                                .small(),
                        );
                    }
                });
            });
        });
    }

    fn render_gallery(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let total = self.filtered_indices.len();
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.add_space(10.0);
            ui.label(RichText::new(format!("{total} elementos")).color(theme::TEXT_MUTED));
            ui.separator();
            ui.label(RichText::new("Tamaño").color(theme::TEXT_MUTED));
            ui.add(
                egui::Slider::new(&mut self.gallery_thumb_size, 110.0..=280.0).show_value(false),
            );
            if ui.button("Volver al visor").clicked() {
                self.view_mode = ViewMode::Viewer;
            }
        });
        ui.separator();

        if total == 0 {
            let rect = ui.available_rect_before_wrap();
            self.render_empty_state(ui, ctx, rect);
            return;
        }

        let padding = 10.0;
        let card_w = self.gallery_thumb_size;
        let card_h = card_w + 30.0;
        let avail_w = (ui.available_width() - padding * 2.0).max(card_w);
        let cols = ((avail_w + padding) / (card_w + padding)).floor().max(1.0) as usize;
        let total_rows = total.div_ceil(cols);

        let mut clicked: Option<usize> = None;
        let selected = self.selected_idx;

        ui.spacing_mut().item_spacing = vec2(padding, padding);
        ScrollArea::vertical()
            .auto_shrink([false, false])
            .show_rows(ui, card_h, total_rows, |ui, row_range| {
                for row in row_range {
                    ui.horizontal(|ui| {
                        ui.add_space(padding);
                        for col in 0..cols {
                            let idx = row * cols + col;
                            if idx >= total {
                                break;
                            }
                            let raw_idx = self.filtered_indices[idx];
                            let (card_rect, resp) =
                                ui.allocate_exact_size(vec2(card_w, card_h), Sense::click());
                            if resp.clicked() {
                                clicked = Some(idx);
                            }

                            let is_sel = selected == Some(idx);
                            let bg = if is_sel {
                                theme::ACCENT_SOFT
                            } else if resp.hovered() {
                                theme::BG_SURFACE_HOVER
                            } else {
                                theme::BG_SURFACE
                            };
                            let border = if is_sel {
                                Stroke::new(2.0, theme::ACCENT)
                            } else {
                                Stroke::new(1.0, theme::BORDER_SUBTLE)
                            };

                            let painter = ui.painter();
                            painter.rect(
                                card_rect,
                                CornerRadius::same(8),
                                bg,
                                border,
                                StrokeKind::Inside,
                            );

                            let thumb_rect = Rect::from_min_max(
                                pos2(card_rect.left() + 6.0, card_rect.top() + 6.0),
                                pos2(card_rect.right() - 6.0, card_rect.bottom() - 28.0),
                            );

                            let item = &self.all_items[raw_idx];
                            if let Some(tex) = self.thumbnails.get(item) {
                                paint_contained_tex(painter, &tex, thumb_rect);
                            } else {
                                let label = if item.is_video() { "VÍDEO" } else { "..." };
                                painter.text(
                                    thumb_rect.center(),
                                    Align2::CENTER_CENTER,
                                    label,
                                    FontId::proportional(13.0),
                                    theme::TEXT_MUTED,
                                );
                            }

                            if item.is_video() {
                                let badge_c =
                                    pos2(thumb_rect.right() - 14.0, thumb_rect.bottom() - 14.0);
                                painter.circle_filled(badge_c, 11.0, Color32::from_black_alpha(185));
                                theme::paint_play_icon(painter, badge_c, 6.0, Color32::WHITE);
                            }

                            let caption_rect = Rect::from_min_max(
                                pos2(card_rect.left() + 8.0, card_rect.bottom() - 24.0),
                                pos2(card_rect.right() - 8.0, card_rect.bottom() - 4.0),
                            );
                            let caption = truncate_middle(&item.name, (card_w / 7.5) as usize);
                            painter
                                .with_clip_rect(caption_rect)
                                .text(
                                    caption_rect.center(),
                                    Align2::CENTER_CENTER,
                                    caption,
                                    FontId::proportional(12.0),
                                    theme::TEXT_PRIMARY,
                                );

                            if resp.hovered() {
                                resp.on_hover_text(&item.name);
                            }
                        }
                    });
                }
            });

        if let Some(idx) = clicked {
            self.select_index(idx, ctx, false);
            self.view_mode = ViewMode::Viewer;
        }
    }

    fn render_modals_and_overlays(&mut self, ctx: &egui::Context) {
        // Delete confirmation window
        if let Some(item) = self.pending_delete.clone() {
            let mut cancel = false;
            let mut confirm = false;
            egui::Window::new("Mover a la Papelera")
                .collapsible(false)
                .resizable(false)
                .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
                .show(ctx, |ui| {
                    ui.label(format!(
                        "¿Mover \"{}\" a la Papelera de reciclaje?",
                        item.name
                    ));
                    ui.add_space(6.0);
                    ui.checkbox(
                        &mut self.skip_delete_confirm,
                        "No volver a preguntar en esta sesión",
                    );
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        if ui
                            .button(RichText::new("Mover a la Papelera").color(theme::DANGER))
                            .clicked()
                        {
                            confirm = true;
                        }
                        if ui.button("Cancelar").clicked() {
                            cancel = true;
                        }
                    });
                });
            if confirm {
                self.pending_delete = None;
                self.perform_delete(item, ctx);
            } else if cancel {
                self.pending_delete = None;
            }
        }

        // Keyboard shortcuts help window
        if self.show_help {
            let mut open = self.show_help;
            egui::Window::new("Atajos de teclado — LumenView")
                .open(&mut open)
                .collapsible(false)
                .resizable(false)
                .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
                .show(ctx, |ui| {
                    egui::Grid::new("help_shortcuts_grid")
                        .num_columns(2)
                        .spacing([18.0, 6.0])
                        .striped(true)
                        .show(ui, |ui| {
                            let rows = [
                                ("← / →  o  A / D", "Archivo anterior / siguiente"),
                                ("Inicio / Fin", "Primer / último archivo"),
                                ("Ctrl + G", "Ir al número de archivo (#N)"),
                                ("Rueda ratón", "Zoom centrado en el cursor"),
                                ("Arrastrar / Doble clic", "Mover imagen / Alternar zoom 200%"),
                                ("+ / -", "Acercar / alejar zoom"),
                                ("0  /  1", "Ajustar a ventana / Píxeles exactos 1:1"),
                                ("N", "Alternar filtro Lanczos-3 / Píxeles exactos"),
                                ("R  /  Shift + R", "Rotar 90° derecha / izquierda"),
                                ("Espacio", "Reproducir o pausar vídeo (o siguiente foto)"),
                                (",  /  .", "Fotograma anterior / siguiente (pausado)"),
                                ("M  /  L", "Silenciar / Repetir vídeo en bucle"),
                                ("G", "Alternar Visor / Cuadrícula de galería"),
                                ("T", "Mostrar / ocultar tira de miniaturas"),
                                ("I", "Mostrar / ocultar panel de detalles y EXIF"),
                                ("S", "Iniciar / detener presentación automática"),
                                ("F  o  F11", "Pantalla completa"),
                                ("Supr", "Mover archivo actual a la Papelera"),
                                ("?  o  H", "Mostrar esta ayuda"),
                                ("Esc", "Cerrar diálogo o salir de pantalla completa"),
                            ];
                            for (k, d) in rows {
                                ui.label(RichText::new(k).monospace().strong());
                                ui.label(d);
                                ui.end_row();
                            }
                        });
                });
            self.show_help = open;
        }

        // Drag-and-drop hover indicator
        if !ctx.input(|i| i.raw.hovered_files.is_empty()) {
            let screen = ctx.viewport_rect();
            egui::Area::new(Id::unique("drop_overlay"))
                .order(Order::Foreground)
                .fixed_pos(screen.min)
                .show(ctx, |ui| {
                    let painter = ui.painter();
                    painter.rect_filled(screen, CornerRadius::ZERO, Color32::from_black_alpha(180));
                    painter.rect_stroke(
                        screen.shrink(16.0),
                        CornerRadius::same(16),
                        Stroke::new(2.5, theme::ACCENT),
                        StrokeKind::Inside,
                    );
                    painter.text(
                        screen.center(),
                        Align2::CENTER_CENTER,
                        "Suelta una carpeta o archivo multimedia aquí",
                        FontId::proportional(22.0),
                        Color32::WHITE,
                    );
                });
        }

        // Ephemeral toast
        if let Some((msg, since)) = &self.toast {
            if since.elapsed() > Duration::from_secs(3) {
                self.toast = None;
            } else {
                let text = msg.clone();
                egui::Area::new(Id::unique("toast_overlay"))
                    .order(Order::Foreground)
                    .anchor(Align2::RIGHT_TOP, vec2(-16.0, 56.0))
                    .show(ctx, |ui| {
                        theme::overlay_pill_frame().show(ui, |ui| {
                            ui.label(text);
                        });
                    });
                ctx.request_repaint_after(Duration::from_millis(200));
            }
        }
    }
}

impl eframe::App for LumenApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();

        self.poll_scan(&ctx);
        let protect = self
            .current_item()
            .map(|i| i.path.clone())
            .unwrap_or_default();
        self.image_loader.poll(&protect);
        self.thumbnails.begin_frame();
        if let Some(vp) = &mut self.video_player {
            vp.update(&ctx);
        }

        self.handle_drag_and_drop(&ctx);
        self.handle_shortcuts(&ctx);
        self.tick_slideshow(&ctx);

        self.render_top_bar(ui, &ctx);
        self.render_filmstrip(ui, &ctx);
        self.render_info_drawer(ui, &ctx);
        self.render_central(ui, &ctx);
        self.render_modals_and_overlays(&ctx);
    }

    fn on_exit(&mut self, gl: Option<&eframe::glow::Context>) {
        self.stop_video();
        if let (Some(gl), Some(renderer)) = (gl, &self.gl_renderer) {
            renderer.lock().unwrap_or_else(|e| e.into_inner()).destroy(gl);
        }
        ffmpeg::kill_all();
    }
}

impl LumenApp {
    fn ensure_fallback_image_tex(
        &mut self,
        ctx: &egui::Context,
        id: u64,
        img: &RgbaImage,
    ) -> egui::TextureId {
        if let Some((cached_id, tex)) = &self.fallback_tex {
            if *cached_id == id {
                return tex.id();
            }
        }
        let tex = ctx.load_texture("lumen-fallback", to_color_image(img), TextureOptions::LINEAR);
        let tex_id = tex.id();
        self.fallback_tex = Some((id, tex));
        tex_id
    }
}

fn srgb_u8_to_linear(c: u8) -> f32 {
    let s = c as f32 / 255.0;
    if s <= 0.04045 {
        s / 12.92
    } else {
        ((s + 0.055) / 1.055).powf(2.4)
    }
}

fn bg_canvas_linear() -> [f32; 3] {
    [
        srgb_u8_to_linear(theme::BG_CANVAS.r()),
        srgb_u8_to_linear(theme::BG_CANVAS.g()),
        srgb_u8_to_linear(theme::BG_CANVAS.b()),
    ]
}

impl Drop for LumenApp {
    fn drop(&mut self) {
        self.stop_video();
        ffmpeg::kill_all();
    }
}

fn info_row(ui: &mut egui::Ui, label: &str, value: &str) {
    ui.label(RichText::new(label).color(theme::TEXT_MUTED));
    ui.label(value);
    ui.end_row();
}

fn paint_contained_tex(painter: &egui::Painter, tex: &egui::TextureHandle, rect: Rect) {
    let sz = tex.resolution_vec2();
    if sz.x <= 0.0 || sz.y <= 0.0 || rect.width() <= 0.0 || rect.height() <= 0.0 {
        return;
    }
    let scale = (rect.width() / sz.x).min(rect.height() / sz.y);
    let draw_rect = Rect::from_center_size(rect.center(), sz * scale);
    painter.image(
        tex.id(),
        draw_rect,
        Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
        Color32::WHITE,
    );
}

fn paint_nav_arrow(painter: &egui::Painter, rect: Rect, right: bool, hovered: bool) {
    let bg = if hovered {
        Color32::from_rgba_premultiplied(30, 34, 46, 225)
    } else {
        Color32::from_rgba_premultiplied(18, 20, 26, 150)
    };
    let stroke = if hovered {
        Stroke::new(1.5, theme::ACCENT)
    } else {
        Stroke::new(1.0, theme::BORDER_SUBTLE)
    };
    let fg = if hovered {
        Color32::WHITE
    } else {
        theme::TEXT_PRIMARY
    };
    painter.rect(rect, CornerRadius::same(14), bg, stroke, StrokeKind::Inside);
    theme::paint_chevron(painter, rect.center(), 14.0, right, fg);
}

fn truncate_middle(s: &str, max_chars: usize) -> String {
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

fn paths_equal(a: &Path, b: &Path) -> bool {
    #[cfg(windows)]
    {
        a.to_string_lossy()
            .eq_ignore_ascii_case(&b.to_string_lossy())
    }
    #[cfg(not(windows))]
    {
        a == b
    }
}
