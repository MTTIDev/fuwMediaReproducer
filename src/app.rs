//! Main `eframe::App` implementation for `fuwMediaReproducer`.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::{DateTime, Local};
use crossbeam_channel::Receiver;
use eframe::egui::{
    self, pos2, vec2, Align, Align2, Color32, CornerRadius, CursorIcon, FontId, Id, Key,
    Order, PointerButton, Pos2, Rect, RichText, ScrollArea, Sense, Stroke, StrokeKind,
    TextureOptions, Vec2,
};
use image::RgbaImage;

use crate::ai_upscaler::{
    self, compute_crop_rect, rect_covers, AiUpscaler, DownloadStatus,
};
use crate::exif_info::{self, ExifField};
use crate::ffmpeg;
use crate::gl_renderer::{FilterMode, MediaGlRenderer};
use crate::i18n::{self, Language};
use crate::image_loader::{to_color_image, ImageLoader};
use crate::media::{
    filter_indices, format_size, format_time, sort_items, spawn_scan, Filter, MediaItem,
    MediaKind, ScanResult, SortKey, IMAGE_EXTENSIONS, VIDEO_EXTENSIONS,
};
use crate::settings::{AiModelId, AppSettings, UpscaleMode, VideoEnhanceMode};
use crate::theme;
use crate::thumbnails::ThumbnailManager;
use crate::video_ai::{self, VideoAiUpscaler};
use crate::video_player::{FrameFormat, VideoFrame, VideoPlayer, SPEEDS};
use crate::viewport::{Viewport, ZoomMode};

type AiOverlayDraw = (u64, Arc<RgbaImage>, [Pos2; 4], f32);

const DEFAULT_MAX_IMAGE_SIDE: u32 = 8192;
const SLIDESHOW_INTERVALS: [u64; 4] = [2, 3, 5, 10];
const FILMSTRIP_HEIGHT: f32 = 104.0;
const FILMSTRIP_SLOT_W: f32 = 88.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViewMode {
    Viewer,
    Gallery,
}

pub struct FuwApp {
    lang: Language,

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
    show_settings: bool,
    fullscreen: bool,

    settings: AppSettings,
    ai_upscaler: AiUpscaler,
    video_ai: VideoAiUpscaler,
    last_ai_view_sig: Option<(u64, AiModelId, [u32; 4])>,
    ai_debounce_since: Option<Instant>,
    last_ai_geom_sig: Option<(u64, u32, i32, i32, u8)>,
    last_video_ai_seq: u64,
    paused_video_rgba: Option<(u64, Arc<RgbaImage>)>,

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
    exif_cache: Option<(PathBuf, Vec<(ExifField, String)>)>,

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

impl FuwApp {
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
        let lang = i18n::load_saved();
        let settings = AppSettings::load();
        let ai_upscaler = AiUpscaler::new(ctx);
        let video_ai = VideoAiUpscaler::new(ctx);

        let mut app = Self {
            lang,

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
            show_settings: false,
            fullscreen: false,

            settings,
            ai_upscaler,
            video_ai,
            last_ai_view_sig: None,
            ai_debounce_since: None,
            last_ai_geom_sig: None,
            last_video_ai_seq: 0,
            paused_video_rgba: None,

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
            last_title: String::from("fuwMediaReproducer"),
        };

        if let Some(path) = initial_path {
            app.open_path(path, ctx);
        }

        app
    }

    fn set_language(&mut self, lang: Language) {
        if self.lang != lang {
            self.lang = lang;
            i18n::save(lang);
        }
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
        self.video_ai.clear();
        self.last_video_ai_seq = 0;
        self.paused_video_rgba = None;
    }

    fn maybe_auto_download(&mut self, model: AiModelId, ctx: &egui::Context) {
        if !self.ai_upscaler.is_model_installed(model)
            && matches!(
                self.ai_upscaler.download_status(),
                DownloadStatus::Idle | DownloadStatus::Error { .. }
            )
        {
            self.ai_upscaler.start_download(model, ctx);
        }
    }

    fn cycle_image_enhance(&mut self, ctx: &egui::Context) {
        self.settings.upscale_mode = match self.settings.upscale_mode {
            UpscaleMode::Off => UpscaleMode::GpuSmart,
            UpscaleMode::GpuSmart => UpscaleMode::AiSuperRes,
            UpscaleMode::AiSuperRes => UpscaleMode::Off,
        };
        if self.settings.upscale_mode != UpscaleMode::Off {
            self.filter_mode = FilterMode::SharpLanczos;
        }
        self.ai_upscaler.clear_cache();
        self.last_ai_view_sig = None;
        self.settings.save();
        if self.settings.upscale_mode == UpscaleMode::AiSuperRes {
            self.maybe_auto_download(self.settings.ai_model, ctx);
        }
    }

    fn cycle_video_enhance(&mut self, ctx: &egui::Context) {
        self.settings.video_enhance_mode = match self.settings.video_enhance_mode {
            VideoEnhanceMode::Off => VideoEnhanceMode::GpuRestore,
            VideoEnhanceMode::GpuRestore => VideoEnhanceMode::AiRealtime,
            VideoEnhanceMode::AiRealtime => VideoEnhanceMode::Off,
        };
        if self.settings.video_enhance_mode != VideoEnhanceMode::Off {
            self.filter_mode = FilterMode::SharpLanczos;
        }
        self.video_ai.clear();
        self.last_video_ai_seq = 0;
        self.ai_upscaler.clear_cache();
        self.last_ai_view_sig = None;
        self.settings.save();
        if self.settings.video_enhance_mode == VideoEnhanceMode::AiRealtime {
            self.maybe_auto_download(self.settings.video_ai_model, ctx);
        }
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
            self.show_toast(self.lang.t().path_not_found);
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
        self.ai_upscaler.clear_cache();
        self.last_ai_view_sig = None;
        self.last_ai_geom_sig = None;
        self.ai_debounce_since = None;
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
        let app_name = self.lang.t().app_name;
        let new_title = match (self.selected_idx, self.current_item()) {
            (Some(i), Some(item)) => format!(
                "{app_name} — {} ({}/{})",
                item.name,
                i + 1,
                self.filtered_indices.len()
            ),
            _ => match &self.current_dir {
                Some(dir) => format!("{app_name} — {}", dir.display()),
                None => app_name.to_string(),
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
        let mut dlg = rfd::FileDialog::new().add_filter(self.lang.t().file_dialog_filter, &exts);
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

        let t = self.lang.t();
        if let Err(e) = trash::delete(&item.path) {
            self.show_toast(format!("{}: {e}", t.trash_failed_prefix));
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
        self.show_toast(format!("{}: {}", t.moved_to_trash_prefix, item.name));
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
            if self.show_settings {
                self.show_settings = false;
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

        if ctx.input(|i| i.modifiers.ctrl && i.key_pressed(Key::Comma)) {
            self.show_settings = !self.show_settings;
            return;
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
                !i.modifiers.ctrl && i.key_pressed(Key::Comma),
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
                let t = self.lang.t();
                self.show_toast(format!(
                    "{}: {}",
                    t.filter_prefix,
                    self.filter_mode.description(self.lang)
                ));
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
                self.video_ai.clear();
                self.last_video_ai_seq = 0;
            }
            if step_fwd {
                if let Some(vp) = &mut self.video_player {
                    vp.step_forward(ctx);
                }
                self.video_ai.clear();
                self.last_video_ai_seq = 0;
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
        let lang = self.lang;
        let t = lang.t();

        egui::Panel::top("top_bar")
            .frame(theme::bar_frame())
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    if ui.button(t.open_folder_btn).on_hover_text(t.open_folder_tip).clicked() {
                        self.open_folder_dialog(ctx);
                    }
                    if ui.button(t.open_file_btn).on_hover_text(t.open_file_tip).clicked() {
                        self.open_file_dialog(ctx);
                    }
                    if ui
                        .checkbox(&mut self.recursive, t.subfolders_chk)
                        .on_hover_text(t.subfolders_tip)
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
                        .selectable_label(!gallery_active, t.viewer_btn)
                        .on_hover_text(t.viewer_tip)
                        .clicked()
                    {
                        self.view_mode = ViewMode::Viewer;
                    }
                    if ui
                        .selectable_label(gallery_active, t.gallery_btn)
                        .on_hover_text(t.gallery_tip)
                        .clicked()
                    {
                        self.view_mode = ViewMode::Gallery;
                    }

                    ui.separator();

                    for f in Filter::ALL {
                        if ui.selectable_label(self.filter == f, f.label(lang)).clicked()
                            && self.filter != f
                        {
                            self.filter = f;
                            let keep = self.current_item().map(|i| i.path.clone());
                            self.rebuild_filtered(keep.as_deref(), ctx);
                        }
                    }

                    let search_resp = ui.add(
                        egui::TextEdit::singleline(&mut self.search_query)
                            .desired_width(116.0)
                            .hint_text(t.search_hint),
                    );
                    if search_resp.changed() {
                        let keep = self.current_item().map(|i| i.path.clone());
                        self.rebuild_filtered(keep.as_deref(), ctx);
                    }
                    if !self.search_query.is_empty()
                        && ui.button("×").on_hover_text(t.clear_search_tip).clicked()
                    {
                        self.search_query.clear();
                        let keep = self.current_item().map(|i| i.path.clone());
                        self.rebuild_filtered(keep.as_deref(), ctx);
                    }

                    egui::ComboBox::from_id_salt("sort_key")
                        .width(84.0)
                        .selected_text(self.sort_key.label(lang))
                        .show_ui(ui, |ui| {
                            for k in SortKey::ALL {
                                if ui.selectable_value(&mut self.sort_key, k, k.label(lang)).clicked()
                                {
                                    self.resort_items(ctx);
                                }
                            }
                        });

                    let dir_label = if self.sort_asc { t.sort_asc } else { t.sort_desc };
                    if ui.button(dir_label).on_hover_text(t.sort_dir_tip).clicked() {
                        self.sort_asc = !self.sort_asc;
                        self.resort_items(ctx);
                    }

                    ui.separator();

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
                        if ui.button("↺").on_hover_text(t.rot_ccw_tip).clicked() {
                            self.viewport.rotate_ccw();
                        }
                        if ui.button("↻").on_hover_text(t.rot_cw_tip).clicked() {
                            self.viewport.rotate_cw();
                        }
                        if ui.button("−").on_hover_text(t.zoom_out_tip).clicked() {
                            self.zoom_step(0.8, ppp);
                        }
                        let zoom_label = match (self.viewport.mode, self.current_content_size()) {
                            (ZoomMode::Fit, _) => t.fit_btn.to_string(),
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
                        if ui.button(zoom_label).on_hover_text(t.fit_tip).clicked() {
                            self.viewport.reset();
                        }
                        if ui.button("+").on_hover_text(t.zoom_in_tip).clicked() {
                            self.zoom_step(1.25, ppp);
                        }
                        if ui.button("1:1").on_hover_text(t.actual_size_tip).clicked() {
                            self.set_actual_size(ppp);
                        }
                        if ui
                            .selectable_label(
                                self.filter_mode == FilterMode::SharpLanczos,
                                self.filter_mode.label(lang),
                            )
                            .on_hover_text(format!("{} (N)", self.filter_mode.description(lang)))
                            .clicked()
                        {
                            self.filter_mode = match self.filter_mode {
                                FilterMode::SharpLanczos => FilterMode::PixelNearest,
                                FilterMode::PixelNearest => FilterMode::SharpLanczos,
                            };
                        }
                        if self.current_item().is_some_and(|i| i.is_image()) {
                            let img_btn = match self.settings.upscale_mode {
                                UpscaleMode::Off => t.enhance_off_btn,
                                UpscaleMode::GpuSmart => t.enhance_gpu_btn,
                                UpscaleMode::AiSuperRes => t.enhance_ai_btn,
                            };
                            if ui
                                .selectable_label(
                                    self.settings.upscale_mode != UpscaleMode::Off,
                                    img_btn,
                                )
                                .on_hover_text(t.img_enhance_tip)
                                .clicked()
                            {
                                self.cycle_image_enhance(ctx);
                            }
                        }
                    }

                    ui.separator();

                    if ui
                        .selectable_label(self.slideshow, t.auto_btn)
                        .on_hover_text(t.auto_tip)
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
                            .selectable_label(self.show_filmstrip, t.strip_btn)
                            .on_hover_text(t.strip_tip)
                            .clicked()
                    {
                        self.show_filmstrip = !self.show_filmstrip;
                    }
                    if ui
                        .selectable_label(self.show_info, t.info_btn)
                        .on_hover_text(t.info_tip)
                        .clicked()
                    {
                        self.show_info = !self.show_info;
                    }
                    if ui
                        .add_enabled(self.current_item().is_some(), egui::Button::new(t.trash_btn))
                        .on_hover_text(t.trash_tip)
                        .clicked()
                    {
                        self.request_delete_current(ctx);
                    }
                    if ui
                        .selectable_label(self.fullscreen, t.fullscreen_btn)
                        .on_hover_text(t.fullscreen_tip)
                        .clicked()
                    {
                        self.toggle_fullscreen(ctx);
                    }
                    if ui
                        .selectable_label(self.show_settings, t.settings_btn)
                        .on_hover_text(t.settings_tip)
                        .clicked()
                    {
                        self.show_settings = !self.show_settings;
                    }
                    if ui.button("?").on_hover_text(t.help_tip).clicked() {
                        self.show_help = !self.show_help;
                    }

                    ui.separator();

                    for l in Language::ALL {
                        if ui
                            .selectable_label(self.lang == l, l.code())
                            .on_hover_text(l.name())
                            .clicked()
                        {
                            self.set_language(l);
                        }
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
                                let badge_c =
                                    pos2(thumb_rect.right() - 10.0, thumb_rect.bottom() - 10.0);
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
        let lang = self.lang;
        let t = lang.t();

        egui::Panel::right("info_drawer")
            .frame(theme::bar_frame())
            .resizable(true)
            .default_size(290.0)
            .min_size(230.0)
            .max_size(420.0)
            .show(ui, |ui| {
                ui.heading(t.details_heading);
                ui.separator();
                let Some(item) = self.current_item().cloned() else {
                    ui.label(RichText::new(t.no_file_selected).color(theme::TEXT_MUTED));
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
                            info_row(
                                ui,
                                t.info_position,
                                &format!("#{idx_display} {} {total}", t.info_of),
                            );
                            info_row(
                                ui,
                                t.info_type,
                                &format!(
                                    "{} (.{})",
                                    if item.is_video() {
                                        t.kind_video
                                    } else {
                                        t.kind_image
                                    },
                                    item.ext.to_uppercase()
                                ),
                            );
                            info_row(ui, t.info_size, &format_size(item.size));
                            if let Some(mtime) = item.modified {
                                let dt: DateTime<Local> = mtime.into();
                                info_row(
                                    ui,
                                    t.info_modified,
                                    &dt.format("%Y-%m-%d %H:%M:%S").to_string(),
                                );
                            }

                            if item.is_image() {
                                if let Some(img) = self.image_loader.get(&item.path) {
                                    let [w, h] = img.original_size;
                                    info_row(ui, t.info_resolution, &format!("{w} × {h} px"));
                                    info_row(
                                        ui,
                                        t.info_icc_color,
                                        if img.icc_converted {
                                            t.icc_converted
                                        } else {
                                            t.icc_direct_srgb
                                        },
                                    );
                                    let scaling_desc = if self.filter_mode == FilterMode::SharpLanczos {
                                        match self.settings.upscale_mode {
                                            UpscaleMode::Off => t.info_upscale_off.to_string(),
                                            UpscaleMode::GpuSmart => format!(
                                                "{} ({}%)",
                                                self.filter_mode.description(lang),
                                                (self.settings.gpu_sharpness * 100.0).round() as u32
                                            ),
                                            UpscaleMode::AiSuperRes => {
                                                let backend = self
                                                    .ai_upscaler
                                                    .active_backend()
                                                    .unwrap_or(t.backend_not_loaded);
                                                format!(
                                                    "{} · {} ({backend})",
                                                    t.ai_badge_ready,
                                                    t.ai_model_name(self.settings.ai_model),
                                                )
                                            }
                                        }
                                    } else {
                                        self.filter_mode.description(lang).to_string()
                                    };
                                    info_row(ui, t.info_gpu_scaling, &scaling_desc);
                                    if img.is_animated() {
                                        info_row(
                                            ui,
                                            t.info_animation,
                                            &format!(
                                                "{} {} ({:.1} s)",
                                                img.frames.len(),
                                                t.frames_word,
                                                img.total_duration.as_secs_f64()
                                            ),
                                        );
                                    }
                                    if img.via_ffmpeg {
                                        info_row(ui, t.info_decoder, t.local_ffmpeg);
                                    }
                                }
                            } else if let Some(vp) = &self.video_player {
                                if let Some(vi) = &vp.info {
                                    info_row(
                                        ui,
                                        t.info_resolution,
                                        &format!("{} × {} px", vi.width, vi.height),
                                    );
                                    let [ow, oh] = vp.out_dimensions();
                                    if ow > 0 && (ow != vi.width || oh != vi.height) {
                                        info_row(
                                            ui,
                                            t.info_video_output,
                                            &format!("{ow} × {oh} px"),
                                        );
                                    }
                                    info_row(ui, t.info_duration, &format_time(vi.duration));
                                    info_row(ui, "FPS", &format!("{:.2}", vi.fps));
                                    info_row(ui, t.info_video_codec, &vi.video_codec);
                                    info_row(
                                        ui,
                                        t.info_pixel_pipeline,
                                        &format!("{} -> {}", vi.pix_fmt, vi.decode_format.label()),
                                    );
                                    let color_desc = if vi.is_hdr {
                                        "HDR -> BT.709 (Hable)"
                                    } else {
                                        vi.matrix.label()
                                    };
                                    info_row(
                                        ui,
                                        t.info_colorimetry,
                                        &format!("{color_desc} · {}", vi.range.label(lang)),
                                    );
                                    info_row(
                                        ui,
                                        t.info_audio,
                                        vi.audio_codec.as_deref().unwrap_or(t.no_audio_track),
                                    );
                                    if !vi.format_name.is_empty() {
                                        info_row(ui, t.info_format, &vi.format_name);
                                    }
                                    if let Some(br) = vi.bit_rate {
                                        info_row(ui, "Bitrate", &format!("{} kbps", br / 1000));
                                    }
                                    let v_scaling = if self.filter_mode == FilterMode::PixelNearest {
                                        self.filter_mode.description(lang).to_string()
                                    } else {
                                        match self.settings.video_enhance_mode {
                                            VideoEnhanceMode::Off => t.info_upscale_off.to_string(),
                                            VideoEnhanceMode::GpuRestore => format!(
                                                "{} ({}%)",
                                                t.video_badge_gpu,
                                                (self.settings.video_restore_strength * 100.0).round()
                                                    as u32
                                            ),
                                            VideoEnhanceMode::AiRealtime => {
                                                let backend = self
                                                    .video_ai
                                                    .active_backend()
                                                    .unwrap_or(t.backend_not_loaded);
                                                format!(
                                                    "{} ({backend})",
                                                    t.ai_model_name(self.settings.video_ai_model)
                                                )
                                            }
                                        }
                                    };
                                    info_row(ui, t.info_gpu_scaling, &v_scaling);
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
                                ui.label(RichText::new(t.exif_heading).strong());
                                ui.add_space(4.0);
                                egui::Grid::new("exif_grid")
                                    .num_columns(2)
                                    .spacing([10.0, 5.0])
                                    .show(ui, |ui| {
                                        for (k, v) in fields {
                                            info_row(ui, k.label(lang), v);
                                        }
                                    });
                            }
                        }
                    }

                    ui.add_space(10.0);
                    ui.separator();
                    ui.label(RichText::new(t.full_path_label).color(theme::TEXT_MUTED).small());
                    ui.label(RichText::new(item.path.to_string_lossy().as_ref()).small());
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if ui.button(t.copy_path_btn).clicked() {
                            ctx.copy_text(item.path.to_string_lossy().into_owned());
                            self.show_toast(t.path_copied);
                        }
                        if ui.button(t.open_explorer_btn).clicked() {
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
        let t = self.lang.t();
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
                animated: bool,
            },
            Video {
                frame: VideoFrame,
                size: Vec2,
            },
        }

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
                        animated: loaded.is_animated(),
                    });
                } else if let Some(err) = self.image_loader.error(&item.path) {
                    status_msg = Some((format!("{}\n{err}", t.image_open_err_prefix), true));
                } else {
                    status_msg = Some((t.loading_image.into(), false));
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
                        status_msg = Some((format!("{}\n{err}", t.video_play_err_prefix), true));
                    } else {
                        status_msg = Some((t.opening_video.into(), false));
                    }
                }
            }
        }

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

            let mut ai_badge: Option<String> = None;
            let mut ai_overlay: Option<AiOverlayDraw> = None;
            let image_enable_fsr = self.settings.upscale_mode != UpscaleMode::Off;
            let mut video_enable_fsr = false;
            let mut video_restore_strength = 0.0_f32;

            match &media {
                ActiveMedia::Image {
                    frame_id,
                    image,
                    animated: false,
                    ..
                } => {
                    if self.settings.upscale_mode == UpscaleMode::AiSuperRes
                        && self.filter_mode == FilterMode::SharpLanczos
                        && phys_scale >= self.settings.ai_zoom_threshold
                    {
                        let (b, ov) = self.update_cropped_ai_overlay(
                            ctx,
                            *frame_id,
                            image,
                            self.settings.ai_model,
                            content,
                            canvas_rect,
                            allow_upscale,
                            ppp,
                            phys_scale,
                        );
                        ai_badge = b.map(str::to_string);
                        ai_overlay = ov;
                    }
                }
                ActiveMedia::Video { frame, .. }
                    if self.filter_mode == FilterMode::SharpLanczos =>
                {
                    match self.settings.video_enhance_mode {
                            VideoEnhanceMode::Off => {}
                            VideoEnhanceMode::GpuRestore => {
                                video_enable_fsr = true;
                                video_restore_strength = self.settings.video_restore_strength;
                                ai_badge = Some(t.video_badge_gpu.to_string());
                            }
                            VideoEnhanceMode::AiRealtime => {
                                match self.ai_upscaler.download_status() {
                                    DownloadStatus::Downloading { .. }
                                    | DownloadStatus::Verifying(_) => {
                                        ai_badge = Some(t.ai_badge_downloading.to_string());
                                    }
                                    DownloadStatus::Error { .. } => {
                                        ai_badge = Some(t.ai_badge_error.to_string());
                                    }
                                    DownloadStatus::Idle => {
                                        let vmodel = self.settings.video_ai_model;
                                        let spec = ai_upscaler::model_spec(vmodel);
                                        let paused = self
                                            .video_player
                                            .as_ref()
                                            .is_some_and(|vp| !vp.is_playing());
                                        let vpath = ai_upscaler::model_path(vmodel)
                                            .filter(|p| ai_upscaler::is_model_installed_at(p));

                                        if let Some(mpath) = vpath {
                                            if video_ai::can_run_realtime(
                                                frame.width,
                                                frame.height,
                                                spec.scale,
                                            ) {
                                                if frame.seq != self.last_video_ai_seq {
                                                    self.last_video_ai_seq = frame.seq;
                                                    self.video_ai.submit_frame(
                                                        frame.clone(),
                                                        vmodel,
                                                        mpath,
                                                    );
                                                }
                                                if let Some(res) = self
                                                    .video_ai
                                                    .current_result()
                                                    .filter(|r| r.model == vmodel)
                                                {
                                                    if !paused || res.source_seq == frame.seq {
                                                        ai_overlay = Some((
                                                            (1u64 << 63) | res.seq,
                                                            res.image.clone(),
                                                            quad,
                                                            phys_scale / res.scale as f32,
                                                        ));
                                                    }
                                                }
                                                if ai_overlay.is_none() {
                                                    video_enable_fsr = true;
                                                    video_restore_strength =
                                                        self.settings.video_restore_strength;
                                                }
                                                ai_badge = if self.video_ai.last_error().is_some() {
                                                    Some(t.ai_badge_error.to_string())
                                                } else if let Some(ms) = self.video_ai.last_ms() {
                                                    Some(format!(
                                                        "{} {}× · {ms:.0} ms",
                                                        t.ai_word, spec.scale
                                                    ))
                                                } else {
                                                    Some(t.ai_badge_busy.to_string())
                                                };
                                            } else if paused
                                                && phys_scale >= self.settings.ai_zoom_threshold
                                            {
                                                let crop_model = if ai_upscaler::model_path(
                                                    self.settings.ai_model,
                                                )
                                                .is_some_and(|p| ai_upscaler::is_model_installed_at(&p))
                                                {
                                                    self.settings.ai_model
                                                } else {
                                                    vmodel
                                                };
                                                let need_conv = self
                                                    .paused_video_rgba
                                                    .as_ref()
                                                    .map(|(s, _)| *s != frame.seq)
                                                    .unwrap_or(true);
                                                if need_conv {
                                                    if let Some(rgba) =
                                                        video_ai::video_frame_to_rgba(frame)
                                                    {
                                                        self.paused_video_rgba =
                                                            Some((frame.seq, Arc::new(rgba)));
                                                    }
                                                }
                                                if let Some((_, paused_img)) =
                                                    self.paused_video_rgba.clone()
                                                {
                                                    video_enable_fsr = true;
                                                    video_restore_strength =
                                                        self.settings.video_restore_strength;
                                                    let (b, ov) = self.update_cropped_ai_overlay(
                                                        ctx,
                                                        (1u64 << 62) | frame.seq,
                                                        &paused_img,
                                                        crop_model,
                                                        content,
                                                        canvas_rect,
                                                        allow_upscale,
                                                        ppp,
                                                        phys_scale,
                                                    );
                                                    ai_badge = b.map(str::to_string);
                                                    ai_overlay = ov;
                                                }
                                            } else {
                                                video_enable_fsr = true;
                                                video_restore_strength =
                                                    self.settings.video_restore_strength;
                                                ai_badge = Some(t.video_badge_ai_cap.to_string());
                                            }
                                        }
                                    }
                                }
                            }
                    }
                }
                _ => {}
            }

            if let Some(renderer) = &self.gl_renderer {
                let renderer = renderer.clone();
                let filter = self.filter_mode;
                let sharpness = self.settings.gpu_sharpness;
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
                                    image_enable_fsr,
                                    sharpness,
                                    bg_linear,
                                    *frame_id,
                                    image,
                                );
                                if let Some((ai_seq, ai_img, ai_quad, ai_phys)) = &ai_overlay {
                                    r.draw_ai_overlay(
                                        gl_painter.gl(),
                                        &info,
                                        *ai_quad,
                                        *ai_phys,
                                        sharpness,
                                        bg_linear,
                                        *ai_seq,
                                        ai_img,
                                    );
                                }
                            }
                            ActiveMedia::Video { frame, .. } => {
                                if let Some((ai_seq, ai_img, ai_quad, ai_phys)) = &ai_overlay {
                                    let is_cropped = *ai_seq < (1u64 << 63);
                                    if is_cropped {
                                        r.draw_video_frame(
                                            gl_painter.gl(),
                                            &info,
                                            quad,
                                            phys_scale,
                                            filter,
                                            video_enable_fsr,
                                            video_restore_strength,
                                            bg_linear,
                                            frame,
                                        );
                                    }
                                    r.draw_ai_overlay(
                                        gl_painter.gl(),
                                        &info,
                                        *ai_quad,
                                        *ai_phys,
                                        sharpness,
                                        bg_linear,
                                        *ai_seq,
                                        ai_img,
                                    );
                                } else {
                                    r.draw_video_frame(
                                        gl_painter.gl(),
                                        &info,
                                        quad,
                                        phys_scale,
                                        filter,
                                        video_enable_fsr,
                                        video_restore_strength,
                                        bg_linear,
                                        frame,
                                    );
                                }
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

            if let Some(badge) = ai_badge {
                egui::Area::new(Id::unique("ai_status_badge"))
                    .order(Order::Middle)
                    .fixed_pos(pos2(canvas_rect.left() + 12.0, canvas_rect.top() + 10.0))
                    .show(ctx, |ui| {
                        theme::overlay_pill_frame().show(ui, |ui| {
                            ui.label(RichText::new(&badge).small().color(theme::ACCENT).strong());
                        });
                    });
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
                    if resp.on_hover_text(t.prev_tip).clicked() {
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
                    if resp.on_hover_text(t.next_tip).clicked() {
                        go_next = true;
                    }
                });

            if go_prev {
                self.step_prev(ctx);
            } else if go_next {
                self.step_next(ctx);
            }
        }

        if item.is_video() {
            self.render_video_controls(ctx, canvas_rect);
        }
    }

    fn render_video_controls(&mut self, ctx: &egui::Context, canvas_rect: Rect) {
        let t = self.lang.t();
        let Some(vp) = &mut self.video_player else {
            return;
        };
        if vp.error.is_some() && !vp.is_ready() {
            return;
        }
        let max_w = (canvas_rect.width() - 32.0).clamp(260.0, 740.0);
        let anchor_pos = pos2(canvas_rect.center().x - max_w * 0.5, canvas_rect.bottom() - 88.0);

        let mut reset_video_ai = false;
        let mut do_cycle_video_enhance = false;
        let v_mode = self.settings.video_enhance_mode;

        egui::Area::new(Id::unique("video_controls_overlay"))
            .order(Order::Middle)
            .fixed_pos(anchor_pos)
            .show(ctx, |ui| {
                ui.set_width(max_w);
                theme::overlay_pill_frame().show(ui, |ui| {
                    let dur = vp.duration().max(0.01);
                    let pos_now = self.scrub_pos.unwrap_or_else(|| vp.position()).clamp(0.0, dur);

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
                            reset_video_ai = true;
                        } else if resp.clicked() && !resp.dragged() {
                            self.scrub_pos = None;
                            vp.seek(slider_val);
                            reset_video_ai = true;
                        }

                        ui.label(
                            RichText::new(format_time(vp.duration()))
                                .monospace()
                                .color(theme::TEXT_MUTED),
                        );
                    });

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
                            theme::paint_pause_icon(
                                ui.painter(),
                                play_rect.center(),
                                7.5,
                                Color32::WHITE,
                            );
                        } else {
                            theme::paint_play_icon(
                                ui.painter(),
                                play_rect.center(),
                                7.0,
                                Color32::WHITE,
                            );
                        }
                        if play_resp.on_hover_text(t.play_pause_tip).clicked() {
                            vp.toggle_play();
                        }

                        if ui.button("-5s").clicked() {
                            vp.skip(-5.0);
                            reset_video_ai = true;
                        }
                        if ui.button("+5s").clicked() {
                            vp.skip(5.0);
                            reset_video_ai = true;
                        }
                        if ui.button("<|").on_hover_text(t.prev_frame_tip).clicked() {
                            vp.step_backward();
                            reset_video_ai = true;
                        }
                        if ui.button("|>").on_hover_text(t.next_frame_tip).clicked() {
                            vp.step_forward(ctx);
                            reset_video_ai = true;
                        }

                        ui.separator();

                        let spd_label = format!("{}x", vp.speed);
                        if ui.button(spd_label).on_hover_text(t.speed_tip).clicked() {
                            let idx = SPEEDS
                                .iter()
                                .position(|s| (*s - vp.speed).abs() < 0.01)
                                .unwrap_or(1);
                            let next = SPEEDS[(idx + 1) % SPEEDS.len()];
                            self.video_speed = next;
                            vp.set_speed(next);
                        }

                        if ui
                            .selectable_label(self.video_loop, t.loop_btn)
                            .on_hover_text(t.loop_tip)
                            .clicked()
                        {
                            self.video_loop = !self.video_loop;
                            vp.looping = self.video_loop && !self.slideshow;
                        }

                        let ve_label = match v_mode {
                            VideoEnhanceMode::Off => t.enhance_off_btn,
                            VideoEnhanceMode::GpuRestore => t.enhance_gpu_btn,
                            VideoEnhanceMode::AiRealtime => t.enhance_ai_btn,
                        };
                        if ui
                            .selectable_label(v_mode != VideoEnhanceMode::Off, ve_label)
                            .on_hover_text(t.video_enhance_tip)
                            .clicked()
                        {
                            do_cycle_video_enhance = true;
                        }

                        ui.separator();

                        let mute_label = if self.video_muted {
                            t.mute_btn
                        } else {
                            t.audio_btn
                        };
                        if ui
                            .selectable_label(self.video_muted, mute_label)
                            .on_hover_text(t.mute_tip)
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
                            .on_hover_text(t.volume_tip)
                            .changed()
                        {
                            self.video_volume = vol;
                            vp.set_volume(vol);
                        }
                    });
                });
            });

        if reset_video_ai {
            self.video_ai.clear();
            self.last_video_ai_seq = 0;
        }
        if do_cycle_video_enhance {
            self.cycle_video_enhance(ctx);
        }
    }

    fn render_empty_state(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, rect: Rect) {
        let t = self.lang.t();
        ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
            ui.centered_and_justified(|ui| {
                ui.vertical_centered(|ui| {
                    ui.add_space(40.0);
                    ui.heading(RichText::new(t.app_name).size(28.0));
                    ui.add_space(6.0);
                    if self.scanning {
                        ui.label(
                            RichText::new(t.scanning_folder)
                                .color(theme::TEXT_MUTED)
                                .size(15.0),
                        );
                    } else if self.current_dir.is_some() && !self.all_items.is_empty() {
                        ui.label(RichText::new(t.no_filter_matches).color(theme::TEXT_MUTED));
                        ui.add_space(10.0);
                        if ui.button(t.clear_filters_btn).clicked() {
                            self.filter = Filter::All;
                            self.search_query.clear();
                            self.rebuild_filtered(None, ctx);
                        }
                    } else if let Some(dir) = &self.current_dir {
                        ui.label(
                            RichText::new(format!(
                                "{}\n{}",
                                t.no_media_found_prefix,
                                dir.display()
                            ))
                            .color(theme::TEXT_MUTED),
                        );
                        ui.add_space(10.0);
                        if ui.button(t.open_another_folder_btn).clicked() {
                            self.open_folder_dialog(ctx);
                        }
                    } else {
                        ui.label(RichText::new(t.tagline).color(theme::TEXT_MUTED));
                        ui.add_space(14.0);
                        ui.horizontal(|ui| {
                            if ui.button(t.open_folder_ellipsis).clicked() {
                                self.open_folder_dialog(ctx);
                            }
                            if ui.button(t.open_file_ellipsis).clicked() {
                                self.open_file_dialog(ctx);
                            }
                        });
                        ui.add_space(10.0);
                        ui.label(
                            RichText::new(t.drop_hint)
                                .color(theme::TEXT_MUTED)
                                .small(),
                        );
                    }
                });
            });
        });
    }

    fn render_gallery(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let t = self.lang.t();
        let total = self.filtered_indices.len();
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.add_space(10.0);
            ui.label(RichText::new(format!("{total} {}", t.items_suffix)).color(theme::TEXT_MUTED));
            ui.separator();
            ui.label(RichText::new(t.size_label).color(theme::TEXT_MUTED));
            ui.add(
                egui::Slider::new(&mut self.gallery_thumb_size, 110.0..=280.0).show_value(false),
            );
            if ui.button(t.back_to_viewer_btn).clicked() {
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
                                let label = if item.is_video() { t.video_badge } else { "..." };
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
        let t = self.lang.t();

        if let Some(item) = self.pending_delete.clone() {
            let mut cancel = false;
            let mut confirm = false;
            egui::Window::new(t.delete_modal_title)
                .collapsible(false)
                .resizable(false)
                .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
                .show(ctx, |ui| {
                    ui.label(format!(
                        "{}{}{}",
                        t.delete_confirm_prefix, item.name, t.delete_confirm_suffix
                    ));
                    ui.add_space(6.0);
                    ui.checkbox(&mut self.skip_delete_confirm, t.skip_confirm_chk);
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        if ui
                            .button(RichText::new(t.delete_modal_title).color(theme::DANGER))
                            .clicked()
                        {
                            confirm = true;
                        }
                        if ui.button(t.cancel_btn).clicked() {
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

        if self.show_help {
            let mut open = self.show_help;
            egui::Window::new(t.help_modal_title)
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
                            for (k, d) in t.shortcuts {
                                ui.label(RichText::new(k).monospace().strong());
                                ui.label(d);
                                ui.end_row();
                            }
                        });
                });
            self.show_help = open;
        }

        if self.show_settings {
            self.render_settings_modal(ctx);
        }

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
                        t.drop_overlay_msg,
                        FontId::proportional(22.0),
                        Color32::WHITE,
                    );
                });
        }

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

    #[allow(clippy::too_many_arguments)]
    fn update_cropped_ai_overlay(
        &mut self,
        ctx: &egui::Context,
        frame_id: u64,
        image: &Arc<RgbaImage>,
        model: AiModelId,
        content: Vec2,
        canvas_rect: Rect,
        allow_upscale: bool,
        ppp: f32,
        phys_scale: f32,
    ) -> (Option<&'static str>, Option<AiOverlayDraw>) {
        let t = self.lang.t();
        match self.ai_upscaler.download_status() {
            DownloadStatus::Downloading { .. } | DownloadStatus::Verifying(_) => {
                return (Some(t.ai_badge_downloading), None);
            }
            DownloadStatus::Error { .. } => return (Some(t.ai_badge_error), None),
            DownloadStatus::Idle => {}
        }

        let Some(mpath) = ai_upscaler::model_path(model)
            .filter(|p| ai_upscaler::is_model_installed_at(p))
        else {
            return (None, None);
        };

        let geom_sig = (
            frame_id,
            (phys_scale * 1000.0).round() as u32,
            self.viewport.pan.x.round() as i32,
            self.viewport.pan.y.round() as i32,
            self.viewport.rotation,
        );
        if self.last_ai_geom_sig != Some(geom_sig) {
            self.last_ai_geom_sig = Some(geom_sig);
            self.ai_debounce_since = Some(Instant::now());
        }

        if let Some(vis) =
            self.viewport
                .visible_content_rect(content, canvas_rect, allow_upscale, ppp)
        {
            let covered = self.ai_upscaler.current_crop().is_some_and(|c| {
                c.frame_id == frame_id && c.model == model && rect_covers(c.rect, vis)
            });
            if !covered {
                let debounce = Duration::from_millis(180);
                let elapsed = self
                    .ai_debounce_since
                    .map(|s| s.elapsed())
                    .unwrap_or(debounce);
                if elapsed >= debounce {
                    if let Some(crop_rect) = compute_crop_rect(image.width(), image.height(), vis) {
                        let sig = (frame_id, model, crop_rect);
                        if self.last_ai_view_sig != Some(sig) {
                            self.last_ai_view_sig = Some(sig);
                            self.ai_upscaler.request_crop(
                                frame_id,
                                image.clone(),
                                crop_rect,
                                model,
                                mpath,
                            );
                        }
                    }
                } else {
                    ctx.request_repaint_after((debounce - elapsed).max(Duration::from_millis(16)));
                }
            }
        }

        let mut overlay = None;
        if let Some(crop) = self
            .ai_upscaler
            .current_crop()
            .filter(|c| c.frame_id == frame_id && c.model == model)
        {
            let [rx, ry, rw, rh] = crop.rect;
            let scale_factor = (crop.image.width() as f32 / rw.max(1) as f32).max(1.0);
            let sub_min = vec2(rx as f32, ry as f32);
            let sub_max = vec2((rx + rw) as f32, (ry + rh) as f32);
            let ai_quad = self.viewport.sub_quad(
                content,
                sub_min,
                sub_max,
                canvas_rect,
                allow_upscale,
                ppp,
            );
            overlay = Some((
                crop.seq,
                crop.image.clone(),
                ai_quad,
                phys_scale / scale_factor,
            ));
        }

        let badge = if self.ai_upscaler.is_busy() {
            Some(t.ai_badge_busy)
        } else if self.ai_upscaler.last_error().is_some() {
            Some(t.ai_badge_error)
        } else if overlay.is_some() {
            Some(t.ai_badge_ready)
        } else {
            None
        };
        (badge, overlay)
    }

    fn render_model_download_ui(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        sel_model: AiModelId,
        is_video_slot: bool,
    ) {
        let t = self.lang.t();
        let installed = self.ai_upscaler.is_model_installed(sel_model);
        match self.ai_upscaler.download_status() {
            DownloadStatus::Downloading {
                model,
                downloaded,
                total,
            } => {
                let frac = if total > 0 {
                    (downloaded as f32 / total as f32).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let mb_done = downloaded as f64 / (1024.0 * 1024.0);
                let mb_total = total as f64 / (1024.0 * 1024.0);
                ui.horizontal(|ui| {
                    ui.add(
                        egui::ProgressBar::new(frac)
                            .desired_width(280.0)
                            .text(format!(
                                "{} — {mb_done:.1} / {mb_total:.1} MB",
                                t.ai_model_name(model)
                            )),
                    );
                    if ui.button(t.cancel_btn).clicked() {
                        self.ai_upscaler.cancel_download();
                    }
                });
            }
            DownloadStatus::Verifying(_) => {
                ui.label(RichText::new(t.model_verifying).color(theme::ACCENT));
            }
            DownloadStatus::Error { model, message } => {
                ui.label(RichText::new(message).small().color(theme::DANGER));
                if ui.button(t.retry_download_btn).clicked() {
                    self.ai_upscaler.start_download(model, ctx);
                }
            }
            DownloadStatus::Idle => {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(format!("{}:", t.model_status_label))
                            .color(theme::TEXT_MUTED),
                    );
                    if installed {
                        ui.label(RichText::new(t.model_installed).color(theme::ACCENT));
                        if ui.button(t.delete_model_btn).clicked() {
                            let _ = self.ai_upscaler.delete_model(sel_model);
                            if is_video_slot {
                                self.video_ai.clear();
                                self.last_video_ai_seq = 0;
                            }
                            self.last_ai_view_sig = None;
                        }
                    } else {
                        ui.label(RichText::new(t.model_not_installed).color(theme::TEXT_MUTED));
                        if ui.button(t.download_btn).clicked() {
                            self.ai_upscaler.start_download(sel_model, ctx);
                        }
                    }
                    if let Some(dir) = ai_upscaler::models_dir() {
                        if ui.button(t.open_models_folder_btn).clicked() {
                            let _ = std::fs::create_dir_all(&dir);
                            let _ = Command::new("explorer").arg(&dir).spawn();
                        }
                    }
                });
            }
        }
    }

    fn render_settings_modal(&mut self, ctx: &egui::Context) {
        let t = self.lang.t();
        let mut open = self.show_settings;
        let mut close_clicked = false;
        let mut settings_changed = false;
        let mut auto_dl_model: Option<AiModelId> = None;

        egui::Window::new(t.settings_modal_title)
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .default_width(500.0)
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                ScrollArea::vertical().max_height(560.0).show(ui, |ui| {
                    ui.heading(t.settings_upscale_heading);
                    ui.add_space(4.0);

                    if ui
                        .radio_value(
                            &mut self.settings.upscale_mode,
                            UpscaleMode::Off,
                            t.option_off_label,
                        )
                        .changed()
                    {
                        settings_changed = true;
                        self.ai_upscaler.clear_cache();
                        self.last_ai_view_sig = None;
                    }
                    ui.indent("opt_img_off", |ui| {
                        ui.label(
                            RichText::new(t.option_image_off_desc)
                                .small()
                                .color(theme::TEXT_MUTED),
                        );
                    });

                    ui.add_space(4.0);
                    if ui
                        .radio_value(
                            &mut self.settings.upscale_mode,
                            UpscaleMode::GpuSmart,
                            t.option_gpu_label,
                        )
                        .changed()
                    {
                        settings_changed = true;
                        self.ai_upscaler.clear_cache();
                        self.last_ai_view_sig = None;
                    }
                    ui.indent("opt_img_1", |ui| {
                        ui.label(
                            RichText::new(t.option_gpu_desc)
                                .small()
                                .color(theme::TEXT_MUTED),
                        );
                        ui.horizontal(|ui| {
                            ui.label(t.sharpness_label);
                            let mut pct = (self.settings.gpu_sharpness * 100.0).round() as u32;
                            if ui
                                .add(egui::Slider::new(&mut pct, 0..=100).suffix("%"))
                                .changed()
                            {
                                self.settings.gpu_sharpness = pct as f32 / 100.0;
                                settings_changed = true;
                            }
                        });
                    });

                    ui.add_space(4.0);
                    if ui
                        .radio_value(
                            &mut self.settings.upscale_mode,
                            UpscaleMode::AiSuperRes,
                            t.option_ai_label,
                        )
                        .changed()
                    {
                        settings_changed = true;
                        self.ai_upscaler.clear_cache();
                        self.last_ai_view_sig = None;
                        if self.settings.upscale_mode == UpscaleMode::AiSuperRes {
                            auto_dl_model = Some(self.settings.ai_model);
                        }
                    }
                    ui.indent("opt_img_2", |ui| {
                        ui.label(
                            RichText::new(t.option_ai_desc)
                                .small()
                                .color(theme::TEXT_MUTED),
                        );
                        ui.add_space(3.0);
                        ui.horizontal(|ui| {
                            ui.label(t.ai_model_label);
                            egui::ComboBox::from_id_salt("settings_img_ai_model")
                                .width(290.0)
                                .selected_text(t.ai_model_name(self.settings.ai_model))
                                .show_ui(ui, |ui| {
                                    for m in AiModelId::IMAGE_MODELS {
                                        if ui
                                            .selectable_value(
                                                &mut self.settings.ai_model,
                                                m,
                                                t.ai_model_name(m),
                                            )
                                            .changed()
                                        {
                                            settings_changed = true;
                                            self.ai_upscaler.clear_cache();
                                            self.last_ai_view_sig = None;
                                            if self.settings.upscale_mode == UpscaleMode::AiSuperRes
                                            {
                                                auto_dl_model = Some(self.settings.ai_model);
                                            }
                                        }
                                    }
                                });
                        });

                        self.render_model_download_ui(ui, ctx, self.settings.ai_model, false);

                        ui.horizontal(|ui| {
                            ui.label(t.ai_threshold_label);
                            let mut th_pct =
                                (self.settings.ai_zoom_threshold * 100.0).round() as u32;
                            if ui
                                .add(egui::Slider::new(&mut th_pct, 125..=400).suffix("%"))
                                .changed()
                            {
                                self.settings.ai_zoom_threshold = th_pct as f32 / 100.0;
                                settings_changed = true;
                            }
                        });

                        let backend_text = self
                            .ai_upscaler
                            .active_backend()
                            .unwrap_or(t.backend_not_loaded);
                        ui.label(
                            RichText::new(format!("{}: {backend_text}", t.active_backend_label))
                                .small()
                                .color(theme::TEXT_MUTED),
                        );
                    });

                    ui.add_space(6.0);
                    ui.separator();
                    ui.heading(t.settings_video_heading);
                    ui.add_space(4.0);

                    if ui
                        .radio_value(
                            &mut self.settings.video_enhance_mode,
                            VideoEnhanceMode::Off,
                            t.option_off_label,
                        )
                        .changed()
                    {
                        settings_changed = true;
                        self.video_ai.clear();
                        self.last_video_ai_seq = 0;
                    }
                    ui.indent("opt_vid_off", |ui| {
                        ui.label(
                            RichText::new(t.option_video_off_desc)
                                .small()
                                .color(theme::TEXT_MUTED),
                        );
                    });

                    ui.add_space(4.0);
                    if ui
                        .radio_value(
                            &mut self.settings.video_enhance_mode,
                            VideoEnhanceMode::GpuRestore,
                            t.video_gpu_label,
                        )
                        .changed()
                    {
                        settings_changed = true;
                        self.video_ai.clear();
                        self.last_video_ai_seq = 0;
                    }
                    ui.indent("opt_vid_1", |ui| {
                        ui.label(
                            RichText::new(t.video_gpu_desc)
                                .small()
                                .color(theme::TEXT_MUTED),
                        );
                        ui.horizontal(|ui| {
                            ui.label(t.video_restore_strength_label);
                            let mut vpct =
                                (self.settings.video_restore_strength * 100.0).round() as u32;
                            if ui
                                .add(egui::Slider::new(&mut vpct, 0..=100).suffix("%"))
                                .changed()
                            {
                                self.settings.video_restore_strength = vpct as f32 / 100.0;
                                settings_changed = true;
                            }
                        });
                    });

                    ui.add_space(4.0);
                    if ui
                        .radio_value(
                            &mut self.settings.video_enhance_mode,
                            VideoEnhanceMode::AiRealtime,
                            t.video_ai_label,
                        )
                        .changed()
                    {
                        settings_changed = true;
                        self.video_ai.clear();
                        self.last_video_ai_seq = 0;
                        if self.settings.video_enhance_mode == VideoEnhanceMode::AiRealtime {
                            auto_dl_model = Some(self.settings.video_ai_model);
                        }
                    }
                    ui.indent("opt_vid_2", |ui| {
                        ui.label(
                            RichText::new(t.video_ai_desc)
                                .small()
                                .color(theme::TEXT_MUTED),
                        );
                        ui.add_space(3.0);
                        ui.horizontal(|ui| {
                            ui.label(t.video_ai_model_label);
                            egui::ComboBox::from_id_salt("settings_vid_ai_model")
                                .width(290.0)
                                .selected_text(t.ai_model_name(self.settings.video_ai_model))
                                .show_ui(ui, |ui| {
                                    for m in AiModelId::VIDEO_MODELS {
                                        if ui
                                            .selectable_value(
                                                &mut self.settings.video_ai_model,
                                                m,
                                                t.ai_model_name(m),
                                            )
                                            .changed()
                                        {
                                            settings_changed = true;
                                            self.video_ai.clear();
                                            self.last_video_ai_seq = 0;
                                            if self.settings.video_enhance_mode
                                                == VideoEnhanceMode::AiRealtime
                                            {
                                                auto_dl_model = Some(self.settings.video_ai_model);
                                            }
                                        }
                                    }
                                });
                        });

                        self.render_model_download_ui(ui, ctx, self.settings.video_ai_model, true);

                        let v_backend = match (
                            self.video_ai.active_backend(),
                            self.video_ai.last_ms(),
                        ) {
                            (Some(b), Some(ms)) => format!("{b} ({ms:.0} ms)"),
                            (Some(b), None) => b.to_string(),
                            (None, _) => t.backend_not_loaded.to_string(),
                        };
                        ui.label(
                            RichText::new(format!("{}: {v_backend}", t.active_backend_label))
                                .small()
                                .color(theme::TEXT_MUTED),
                        );
                    });

                    ui.add_space(6.0);
                    ui.separator();
                    ui.heading(t.settings_language_heading);
                    ui.horizontal(|ui| {
                        for l in Language::ALL {
                            if ui.selectable_label(self.lang == l, l.name()).clicked() {
                                self.set_language(l);
                            }
                        }
                    });

                    ui.add_space(6.0);
                    ui.separator();
                    ui.heading(t.settings_privacy_heading);
                    ui.label(
                        RichText::new(t.settings_privacy_note)
                            .small()
                            .color(theme::TEXT_MUTED),
                    );
                });

                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui.button(t.close_btn).clicked() {
                        close_clicked = true;
                    }
                });
            });

        if let Some(m) = auto_dl_model {
            self.maybe_auto_download(m, ctx);
        }
        if close_clicked {
            open = false;
        }
        self.show_settings = open;
        if settings_changed {
            self.settings.save();
        }
    }
}

impl eframe::App for FuwApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();

        self.poll_scan(&ctx);
        let protect = self
            .current_item()
            .map(|i| i.path.clone())
            .unwrap_or_default();
        self.image_loader.poll(&protect);
        self.ai_upscaler.poll();
        self.video_ai.poll();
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
        self.ai_upscaler.shutdown();
        self.video_ai.shutdown();
        if let (Some(gl), Some(renderer)) = (gl, &self.gl_renderer) {
            renderer.lock().unwrap_or_else(|e| e.into_inner()).destroy(gl);
        }
        ffmpeg::kill_all();
    }
}

impl Drop for FuwApp {
    fn drop(&mut self) {
        self.stop_video();
        self.ai_upscaler.shutdown();
        self.video_ai.shutdown();
        ffmpeg::kill_all();
    }
}

impl FuwApp {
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
        let tex = ctx.load_texture("fuw-fallback", to_color_image(img), TextureOptions::LINEAR);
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
