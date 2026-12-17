//! Main `eframe::App` wiring state, media pipelines, shortcuts, and studio UI.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crossbeam_channel::{unbounded, Receiver, Sender};
use eframe::egui::{
    self, pos2, vec2, Color32, CornerRadius, CursorIcon, Id, Key, Order, PointerButton, Popup,
    Pos2, Rect, Sense, Stroke, StrokeKind, TextureOptions, Vec2,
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
    filter_indices, sort_items, spawn_scan, Filter, MediaItem, MediaKind, ScanResult, SortKey,
    IMAGE_EXTENSIONS, VIDEO_EXTENSIONS,
};
use crate::reconstruct::{
    self, ReconstructEngine, ReconstructPlan,
};
use crate::scrub_preview::{PreviewFrame, ScrubPreviewManager};
use crate::settings::{AiModelId, AppSettings, UpscaleMode, VideoEnhanceMode};
use crate::theme::{self, Icon};
use crate::thumbnails::ThumbnailManager;
use crate::ui::empty_state;
use crate::ui::filmstrip::{self, FILMSTRIP_H};
use crate::ui::gallery;
use crate::ui::hud::{self, CompareOverlayActions, HudActions, HudState};
use crate::ui::info_drawer;
use crate::ui::seek_bar::PreviewCardAnimState;
use crate::ui::settings::{self, DeleteConfirmOutcome, SettingsActions};
use crate::ui::toasts::{ToastKind, ToastManager};
use crate::ui::top_bar::{self, TopBarState};
use crate::ui::{SettingsTab, ViewMode};
use crate::video_ai::{self, VideoAiUpscaler};
use crate::video_player::{FrameFormat, VideoFrame, VideoPlayer};
use crate::viewport::Viewport;
use crate::win_job;

type AiOverlayDraw = (u64, Arc<RgbaImage>, [Pos2; 4], f32, Option<f32>);

const DEFAULT_MAX_IMAGE_SIDE: u32 = 8192;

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
    search_open: bool,
    focus_search_next: bool,

    view_mode: ViewMode,
    show_filmstrip: bool,
    show_info: bool,
    show_settings: bool,
    settings_tab: SettingsTab,
    fullscreen: bool,

    settings: AppSettings,
    ai_upscaler: AiUpscaler,
    video_ai: VideoAiUpscaler,
    reconstruct: ReconstructEngine,
    scrub_preview: ScrubPreviewManager,
    reconstruct_dl_queue: Vec<AiModelId>,

    last_ai_view_sig: Option<(u64, AiModelId, [u32; 4])>,
    ai_debounce_since: Option<Instant>,
    last_ai_geom_sig: Option<(u64, u32, i32, i32, u8)>,
    last_video_ai_seq: u64,
    paused_video_rgba: Option<(u64, Arc<RgbaImage>)>,
    paused_since: Option<Instant>,
    last_paused_frame_seq: u64,

    // Paused-frame Compare state
    compare_active: bool,
    compare_wipe_mode: bool,
    compare_wipe_frac: f32,
    compare_hold_original: bool,
    save_png_tx: Sender<Result<PathBuf, String>>,
    save_png_rx: Receiver<Result<PathBuf, String>>,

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

    // Video playback, scrubbing & audio device
    audio_sink: Option<rodio::MixerDeviceSink>,
    video_player: Option<VideoPlayer>,
    scrub_video_opened: Option<PathBuf>,
    video_volume: f32,
    video_muted: bool,
    video_loop: bool,
    video_speed: f32,
    scrub_pos: Option<f64>,
    scrub_hover_t: Option<f64>,
    scrub_was_playing: bool,
    scrub_live_preview: Option<PreviewFrame>,
    preview_card_anim: PreviewCardAnimState,
    hud_show_remaining: bool,

    // Unified zoom / pan / rotation
    viewport: Viewport,
    last_canvas_size: Vec2,

    // Quick jump & focus
    jump_input: String,
    jump_editing: bool,
    focus_jump_next: bool,
    filmstrip_scroll_to_selected: bool,

    // Slideshow
    slideshow: bool,
    slideshow_secs: u64,
    slideshow_tick: Instant,

    // Delete to trash modal
    pending_delete: Option<MediaItem>,

    // Activity & diagnostics
    last_activity: Instant,
    show_perf_overlay: bool,
    toasts: ToastManager,
    last_title: String,
}

impl FuwApp {
    pub fn new(cc: &eframe::CreationContext<'_>, initial_path: Option<PathBuf>) -> Self {
        win_job::apply_dark_titlebar(cc, theme::BASE_RGB, theme::TEXT_HI_RGB);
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
        let reconstruct = ReconstructEngine::new(ctx);
        let scrub_preview = ScrubPreviewManager::new(ctx);
        let (save_png_tx, save_png_rx) = unbounded();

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
            search_open: false,
            focus_search_next: false,

            view_mode: ViewMode::Viewer,
            show_filmstrip: true,
            show_info: false,
            show_settings: false,
            settings_tab: SettingsTab::General,
            fullscreen: false,

            settings,
            ai_upscaler,
            video_ai,
            reconstruct,
            scrub_preview,
            reconstruct_dl_queue: Vec::new(),

            last_ai_view_sig: None,
            ai_debounce_since: None,
            last_ai_geom_sig: None,
            last_video_ai_seq: 0,
            paused_video_rgba: None,
            paused_since: None,
            last_paused_frame_seq: 0,

            compare_active: false,
            compare_wipe_mode: true,
            compare_wipe_frac: 0.5,
            compare_hold_original: false,
            save_png_tx,
            save_png_rx,

            gallery_thumb_size: 184.0,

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
            scrub_video_opened: None,
            video_volume: 1.0,
            video_muted: false,
            video_loop: false,
            video_speed: 1.0,
            scrub_pos: None,
            scrub_hover_t: None,
            scrub_was_playing: false,
            scrub_live_preview: None,
            preview_card_anim: PreviewCardAnimState::default(),
            hud_show_remaining: false,

            viewport: Viewport::default(),
            last_canvas_size: vec2(1000.0, 600.0),

            jump_input: String::new(),
            jump_editing: false,
            focus_jump_next: false,
            filmstrip_scroll_to_selected: false,

            slideshow: false,
            slideshow_secs: 4,
            slideshow_tick: Instant::now(),

            pending_delete: None,

            last_activity: Instant::now(),
            show_perf_overlay: false,
            toasts: ToastManager::default(),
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

    fn current_item(&self) -> Option<&MediaItem> {
        let f_idx = self.selected_idx?;
        let raw_idx = *self.filtered_indices.get(f_idx)?;
        self.all_items.get(raw_idx)
    }

    fn stop_video(&mut self) {
        if let Some(mut player) = self.video_player.take() {
            player.stop();
        }
        self.scrub_video_opened = None;
        self.scrub_preview.clear();
        self.scrub_pos = None;
        self.scrub_hover_t = None;
        self.scrub_was_playing = false;
        self.scrub_live_preview = None;
        self.preview_card_anim.reset();
        self.video_ai.clear();
        self.last_video_ai_seq = 0;
        self.paused_video_rgba = None;
        self.paused_since = None;
        self.last_paused_frame_seq = 0;
        self.reconstruct.clear_all();
        self.compare_active = false;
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

    fn enqueue_model_downloads(&mut self, models: Vec<AiModelId>, ctx: &egui::Context) {
        for m in models {
            if !self.ai_upscaler.is_model_installed(m) && !self.reconstruct_dl_queue.contains(&m) {
                self.reconstruct_dl_queue.push(m);
            }
        }
        self.pump_download_queue(ctx);
    }

    fn pump_download_queue(&mut self, ctx: &egui::Context) {
        if matches!(
            self.ai_upscaler.download_status(),
            DownloadStatus::Idle
        ) {
            while let Some(next_m) = self.reconstruct_dl_queue.first().copied() {
                self.reconstruct_dl_queue.remove(0);
                if !self.ai_upscaler.is_model_installed(next_m) {
                    self.ai_upscaler.start_download(next_m, ctx);
                    break;
                }
            }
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
            self.toasts.push(self.lang.t().path_not_found, ToastKind::Error);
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
        if self.settings.skip_delete_confirm {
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
            self.toasts.push(
                format!("{}: {e}", t.trash_failed_prefix),
                ToastKind::Error,
            );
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
        self.toasts.push(
            format!("{}: {}", t.moved_to_trash_prefix, item.name),
            ToastKind::Info,
        );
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

    fn reset_video_ai_state(&mut self) {
        self.video_ai.clear();
        self.last_video_ai_seq = 0;
        self.paused_video_rgba = None;
        self.paused_since = None;
        self.reconstruct.cancel();
        self.reconstruct.clear_active();
        self.compare_active = false;
    }

    fn current_reconstruct_plan(&self, ppp: f32) -> ReconstructPlan {
        let flux_ready = self
            .ai_upscaler
            .is_model_installed(reconstruct::RECONSTRUCT_DIFFUSION_MODEL);
        let Some(vp) = &self.video_player else {
            return reconstruct::plan_reconstruction(1280, 720, None, &self.settings, flux_ready);
        };
        let [fw, fh] = vp.out_dimensions();
        let content = vec2(fw.max(2) as f32, fh.max(2) as f32);
        let canvas_rect = Rect::from_min_size(Pos2::ZERO, self.last_canvas_size);
        let zoomed_roi = if !self.viewport.is_fit() {
            self.viewport
                .visible_content_rect(content, canvas_rect, true, ppp)
                .map(|[vx, vy, vw, vh]| {
                    let x0 = vx.saturating_sub(32);
                    let y0 = vy.saturating_sub(32);
                    let x1 = vx.saturating_add(vw).saturating_add(32).min(fw.max(2));
                    let y1 = vy.saturating_add(vh).saturating_add(32).min(fh.max(2));
                    [x0, y0, x1.saturating_sub(x0).max(2), y1.saturating_sub(y0).max(2)]
                })
        } else {
            None
        };
        reconstruct::plan_reconstruction(
            fw.max(2),
            fh.max(2),
            zoomed_roi,
            &self.settings,
            flux_ready,
        )
    }

    fn trigger_reconstruct(&mut self, ctx: &egui::Context) {
        let Some(vp) = &mut self.video_player else {
            return;
        };
        if vp.is_playing() {
            self.toasts
                .push(self.lang.t().reconstruct_pause_first, ToastKind::Warning);
            return;
        }
        let Some(frame) = vp.current_frame().cloned() else {
            return;
        };

        let ppp = ctx.pixels_per_point();
        let mut plan = self.current_reconstruct_plan(ppp);

        // Restore instantly if this exact frame + model was already reconstructed cleanly!
        if self
            .reconstruct
            .restore_for_frame_model(frame.seq, plan.model)
            .is_some()
        {
            self.compare_active = true;
            return;
        }

        if !self.ai_upscaler.is_model_installed(plan.model) {
            if plan.model == reconstruct::RECONSTRUCT_DIFFUSION_MODEL {
                self.enqueue_model_downloads(vec![reconstruct::RECONSTRUCT_DIFFUSION_MODEL], ctx);
                self.toasts
                    .push(self.lang.t().ai_badge_downloading, ToastKind::Info);
                return;
            }
            let alt = if plan.model == reconstruct::RECONSTRUCT_QUALITY_MODEL {
                reconstruct::RECONSTRUCT_FAST_MODEL
            } else {
                reconstruct::RECONSTRUCT_QUALITY_MODEL
            };
            if self.ai_upscaler.is_model_installed(alt) {
                plan.model = alt;
                let spec = ai_upscaler::model_spec(alt);
                plan.tile_in = spec.tile_in;
                plan.tile_pad = spec.tile_pad;
            } else {
                // Trigger automatic download of the active planned model first, then its companion.
                self.enqueue_model_downloads(vec![plan.model, alt], ctx);
                self.toasts
                    .push(self.lang.t().ai_badge_downloading, ToastKind::Info);
                return;
            }
        }

        if let Err(err) = self.reconstruct.start(frame, plan) {
            self.toasts.push(err, ToastKind::Error);
        } else {
            self.compare_active = false;
        }
    }

    fn save_current_or_reconstructed_png(&mut self, ctx: &egui::Context) {
        let Some(item) = self.current_item().cloned() else {
            return;
        };
        let (img_arc, suffix) = if let Some(res) = self
            .reconstruct
            .active()
            .filter(|_r| self.compare_active || !self.video_player.as_ref().is_some_and(|vp| vp.is_playing()))
        {
            (res.image.clone(), format!("_reconstructed_{}x", res.scale))
        } else if let Some(vp) = &self.video_player {
            let Some(frame) = vp.current_frame() else {
                return;
            };
            let Some(rgba) = video_ai::video_frame_to_rgba(frame) else {
                return;
            };
            (Arc::new(rgba), "_frame".to_string())
        } else if let Some(loaded) = self.image_loader.get(&item.path) {
            let (f_idx, _) = loaded.frame_at(self.anim_started.elapsed());
            (loaded.frames[f_idx].clone(), "_export".to_string())
        } else {
            return;
        };

        let pts = self
            .video_player
            .as_ref()
            .map(|v| v.position())
            .unwrap_or(0.0);
        let stem = item
            .path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("frame");
        let ms_tot = (pts.max(0.0) * 1000.0).round() as u64;
        let hrs = ms_tot / 3_600_000;
        let mins = (ms_tot % 3_600_000) / 60_000;
        let secs = (ms_tot % 60_000) / 1000;
        let ms = ms_tot % 1000;
        let default_name = if item.is_video() {
            format!("{stem}_{hrs:02}h{mins:02}m{secs:02}s_{ms:03}{suffix}.png")
        } else {
            format!("{stem}{suffix}.png")
        };

        let mut dlg = rfd::FileDialog::new()
            .add_filter("PNG", &["png"])
            .set_file_name(&default_name);
        if let Some(dir) = item.path.parent() {
            dlg = dlg.set_directory(dir);
        }
        if let Some(dest) = dlg.save_file() {
            reconstruct::save_reconstruct_png_async(
                img_arc,
                dest,
                self.save_png_tx.clone(),
                ctx.clone(),
            );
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
        // Hold C peeks original during Compare
        self.compare_hold_original = self.compare_active
            && !ctx.egui_wants_keyboard_input()
            && ctx.input(|i| i.key_down(Key::C));

        if ctx.input(|i| i.key_pressed(Key::Escape)) {
            if self.pending_delete.is_some() {
                self.pending_delete = None;
                return;
            }
            if self.show_settings {
                self.show_settings = false;
                return;
            }
            if self.reconstruct.is_busy() {
                self.reconstruct.cancel();
                return;
            }
            if self.compare_active {
                self.compare_active = false;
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
        if ctx.input(|i| i.modifiers.ctrl && i.key_pressed(Key::O)) {
            let shift = ctx.input(|i| i.modifiers.shift);
            if shift {
                self.open_file_dialog(ctx);
            } else {
                self.open_folder_dialog(ctx);
            }
            return;
        }
        if ctx.input(|i| i.modifiers.ctrl && i.key_pressed(Key::F)) {
            self.search_open = true;
            self.focus_search_next = true;
            return;
        }
        if ctx.input(|i| i.modifiers.ctrl && i.key_pressed(Key::G)) {
            self.jump_editing = true;
            self.focus_jump_next = true;
            return;
        }
        if ctx.input(|i| i.modifiers.ctrl && i.key_pressed(Key::S)) {
            self.save_current_or_reconstructed_png(ctx);
            return;
        }
        if ctx.input(|i| i.key_pressed(Key::F12)) {
            self.show_perf_overlay = !self.show_perf_overlay;
            return;
        }

        if self.pending_delete.is_some() || self.show_settings || ctx.egui_wants_keyboard_input() {
            return;
        }

        let is_video = self.current_item().is_some_and(|it| it.is_video());
        let (
            arrow_left,
            arrow_right,
            arrow_up,
            arrow_down,
            shift,
            key_a,
            key_d,
            page_up,
            page_down,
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
            key_e,
            key_x,
        ) = ctx.input(|i| {
            let s = i.modifiers.shift;
            (
                i.key_pressed(Key::ArrowLeft),
                i.key_pressed(Key::ArrowRight),
                i.key_pressed(Key::ArrowUp),
                i.key_pressed(Key::ArrowDown),
                s,
                i.key_pressed(Key::A),
                i.key_pressed(Key::D),
                i.key_pressed(Key::PageUp),
                i.key_pressed(Key::PageDown),
                i.key_pressed(Key::Home),
                i.key_pressed(Key::End),
                i.key_pressed(Key::Space),
                i.key_pressed(Key::Plus) || i.key_pressed(Key::Equals),
                i.key_pressed(Key::Minus),
                i.key_pressed(Key::Num0),
                i.key_pressed(Key::Num1),
                !s && i.key_pressed(Key::R),
                s && i.key_pressed(Key::R),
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
                i.key_pressed(Key::E),
                i.key_pressed(Key::X),
            )
        });

        if help {
            self.settings_tab = SettingsTab::Shortcuts;
            self.show_settings = true;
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

            // Contextual file switch vs video seek
            if is_video {
                if key_a || page_up {
                    self.step_prev(ctx);
                } else if key_d || page_down {
                    self.step_next(ctx);
                } else if arrow_left {
                    let delta = if shift { -1.0 } else { -5.0 };
                    if let Some(vp) = &mut self.video_player {
                        vp.skip(delta);
                    }
                    self.reset_video_ai_state();
                } else if arrow_right {
                    let delta = if shift { 1.0 } else { 5.0 };
                    if let Some(vp) = &mut self.video_player {
                        vp.skip(delta);
                    }
                    self.reset_video_ai_state();
                }
                if arrow_up || arrow_down {
                    let delta = if arrow_up { 0.05 } else { -0.05 };
                    self.video_volume = (self.video_volume + delta).clamp(0.0, 1.0);
                    self.video_muted = false;
                    if let Some(vp) = &mut self.video_player {
                        vp.muted = false;
                        vp.set_volume(self.video_volume);
                    }
                }
            } else if arrow_left || key_a || page_up {
                self.step_prev(ctx);
            } else if arrow_right || key_d || page_down {
                self.step_next(ctx);
            }

            if first {
                self.go_first(ctx);
            } else if last {
                self.go_last(ctx);
            }

            if space {
                if let Some(vp) = &mut self.video_player {
                    vp.toggle_play();
                    if vp.is_playing() {
                        self.reconstruct.cancel();
                        self.compare_active = false;
                    }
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
                self.toasts.push(
                    format!("{}: {}", t.filter_prefix, self.filter_mode.description(self.lang)),
                    ToastKind::Info,
                );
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
                self.reset_video_ai_state();
            }
            if step_fwd {
                if let Some(vp) = &mut self.video_player {
                    vp.step_forward(ctx);
                }
                self.reset_video_ai_state();
            }
            if is_video && key_e {
                self.trigger_reconstruct(ctx);
            }
            if is_video && key_x && self.reconstruct.active().is_some() {
                if self.compare_active {
                    self.compare_wipe_mode = !self.compare_wipe_mode;
                } else {
                    self.compare_active = true;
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

    fn apply_top_bar_actions(&mut self, act: top_bar::TopBarActions, ctx: &egui::Context) {
        if act.open_folder {
            self.open_folder_dialog(ctx);
        }
        if act.open_file {
            self.open_file_dialog(ctx);
        }
        if act.rescan {
            if let Some(dir) = self.current_dir.clone() {
                let keep = self.current_item().map(|i| i.path.clone());
                self.start_scan(dir, keep, ctx);
            }
        }
        if act.filter_changed {
            let keep = self.current_item().map(|i| i.path.clone());
            self.rebuild_filtered(keep.as_deref(), ctx);
        }
        if act.sort_changed {
            self.resort_items(ctx);
        }
        if act.commit_jump {
            self.commit_jump(ctx);
        }
        if act.toggle_fullscreen {
            self.toggle_fullscreen(ctx);
        }
        if act.request_delete {
            self.request_delete_current(ctx);
        }
        if act.open_shortcuts {
            self.settings_tab = SettingsTab::Shortcuts;
            self.show_settings = true;
        } else if act.open_settings {
            self.show_settings = true;
        }
        if act.slideshow_toggled {
            self.slideshow_tick = Instant::now();
            if let Some(vp) = &mut self.video_player {
                vp.looping = self.video_loop && !self.slideshow;
            }
        }
    }

    fn apply_hud_actions(&mut self, act: HudActions, ctx: &egui::Context) {
        let ppp = ctx.pixels_per_point();
        if act.interact_active {
            self.last_activity = Instant::now();
        }
        if act.toggle_play {
            if let Some(vp) = &mut self.video_player {
                vp.toggle_play();
                if vp.is_playing() {
                    self.reconstruct.cancel();
                    self.compare_active = false;
                }
            }
        }
        if act.scrub_started {
            if let Some(vp) = &mut self.video_player {
                self.scrub_was_playing = vp.pause_for_scrub();
            }
            self.compare_active = false;
            self.reconstruct.cancel();
        }
        if let Some((pt, track_w)) = act.preview_requested_at {
            let card_side = if self
                .video_player
                .as_ref()
                .and_then(|vp| vp.info.as_ref())
                .is_some_and(|i| i.height > i.width)
            {
                (200.0 * ppp).round() as u32
            } else {
                (240.0 * ppp).round() as u32
            };
            let pf = self.scrub_preview.request(pt, track_w * ppp, card_side);
            if act.scrub_dragged_to.is_some() {
                self.scrub_live_preview = pf;
            }
        }
        if let Some(target) = act.scrub_committed_to {
            if let Some(vp) = &mut self.video_player {
                vp.finish_scrub(target, self.scrub_was_playing);
            }
            self.scrub_was_playing = false;
            self.scrub_live_preview = None;
            self.scrub_preview.end_hover();
            self.preview_card_anim.reset();
            self.reset_video_ai_state();
        }
        if let Some(delta) = act.skip_delta {
            if let Some(vp) = &mut self.video_player {
                vp.skip(delta);
            }
            self.reset_video_ai_state();
        }
        if act.step_back {
            if let Some(vp) = &mut self.video_player {
                vp.step_backward();
            }
            self.reset_video_ai_state();
        }
        if act.step_fwd {
            if let Some(vp) = &mut self.video_player {
                vp.step_forward(ctx);
            }
            self.reset_video_ai_state();
        }
        if let Some(spd) = act.set_speed {
            self.video_speed = spd;
            if let Some(vp) = &mut self.video_player {
                vp.set_speed(spd);
            }
        }
        if act.toggle_mute {
            self.video_muted = !self.video_muted;
            if let Some(vp) = &mut self.video_player {
                vp.muted = self.video_muted;
                vp.set_volume(self.video_volume);
            }
        }
        if let Some(v) = act.set_volume {
            self.video_volume = v;
            self.video_muted = false;
            if let Some(vp) = &mut self.video_player {
                vp.muted = false;
                vp.set_volume(v);
            }
        }
        if act.toggle_loop {
            self.video_loop = !self.video_loop;
            if let Some(vp) = &mut self.video_player {
                vp.looping = self.video_loop && !self.slideshow;
            }
        }
        if act.toggle_fullscreen {
            self.toggle_fullscreen(ctx);
        }
        if act.settings_changed {
            if self.settings.video_enhance_mode != VideoEnhanceMode::Off
                || self.settings.upscale_mode != UpscaleMode::Off
            {
                self.filter_mode = FilterMode::SharpLanczos;
            }
            self.ai_upscaler.clear_cache();
            self.last_ai_view_sig = None;
            self.settings.save();
            if self.settings.upscale_mode == UpscaleMode::AiSuperRes {
                self.maybe_auto_download(self.settings.ai_model, ctx);
            }
        }
        if act.video_enhance_changed {
            self.video_ai.clear();
            self.last_video_ai_seq = 0;
            if self.settings.video_enhance_mode == VideoEnhanceMode::AiRealtime {
                self.maybe_auto_download(self.settings.video_ai_model, ctx);
            }
        }
        if act.download_video_model {
            self.maybe_auto_download(self.settings.video_ai_model, ctx);
        }
        if act.start_reconstruct {
            self.trigger_reconstruct(ctx);
        }
        if act.cancel_reconstruct {
            self.reconstruct.cancel();
        }
        if let Some(models) = act.download_reconstruct_models {
            self.enqueue_model_downloads(models, ctx);
        }
        if act.toggle_compare && self.reconstruct.active().is_some() {
            self.compare_active = !self.compare_active;
        }
        if let Some(f) = act.zoom_delta {
            self.zoom_step(f, ppp);
        }
        if act.zoom_fit {
            self.viewport.reset();
        }
        if act.zoom_1_to_1 {
            self.set_actual_size(ppp);
        }
        if act.rotate_delta > 0 {
            self.viewport.rotate_cw();
        } else if act.rotate_delta < 0 {
            self.viewport.rotate_ccw();
        }
        if act.toggle_filter_mode {
            let t = self.lang.t();
            self.toasts.push(
                format!("{}: {}", t.filter_prefix, self.filter_mode.description(self.lang)),
                ToastKind::Info,
            );
        }
        if act.save_frame_png {
            self.save_current_or_reconstructed_png(ctx);
        }
    }

    fn render_viewer(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        hud_alpha: f32,
        hud_interact_out: &mut bool,
    ) {
        let t = self.lang.t();
        let canvas_rect = ui.available_rect_before_wrap();
        self.last_canvas_size = canvas_rect.size();

        if self.filtered_indices.is_empty() {
            let e_act = empty_state::render_empty_state(
                ui,
                canvas_rect,
                &t,
                self.scanning,
                self.current_dir.as_deref(),
                !self.all_items.is_empty(),
            );
            if e_act.open_folder {
                self.open_folder_dialog(ctx);
            }
            if e_act.open_file {
                self.open_file_dialog(ctx);
            }
            if e_act.clear_filters {
                self.filter = Filter::All;
                self.search_query.clear();
                self.rebuild_filtered(None, ctx);
            }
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
        let mut image_phys_scale = 1.0_f32;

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
            } else if hud_alpha <= 0.05 && canvas_resp.hovered() && !Popup::is_any_open(ctx) {
                ctx.set_cursor_icon(CursorIcon::None);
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
            image_phys_scale = phys_scale;

            let mut ai_overlay: Option<AiOverlayDraw> = None;
            let image_enable_fsr = self.settings.upscale_mode != UpscaleMode::Off;
            let mut video_enable_fsr = false;
            let mut video_restore_strength = 0.0_f32;
            let reconstruct_busy = self.reconstruct.is_busy();

            match &media {
                ActiveMedia::Image {
                    frame_id,
                    image,
                    animated: false,
                    ..
                } if !reconstruct_busy => {
                    if self.settings.upscale_mode == UpscaleMode::AiSuperRes
                        && self.filter_mode == FilterMode::SharpLanczos
                        && phys_scale >= self.settings.ai_zoom_threshold
                    {
                        ai_overlay = self.update_cropped_ai_overlay(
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
                    }
                }
                ActiveMedia::Video { frame, .. } => {
                    // 1. Progressive reveal while reconstruction runs on paused frame.
                    if reconstruct_busy {
                        if let Some(prog) = self.reconstruct.progress() {
                            if let Some(partial) = &prog.partial {
                                let [rx, ry, rw, rh] = prog.roi;
                                let sf = (partial.width() as f32 / rw.max(1) as f32).max(1.0);
                                let ov_quad = self.viewport.sub_quad(
                                    content,
                                    vec2(rx as f32, ry as f32),
                                    vec2((rx + rw) as f32, (ry + rh) as f32),
                                    canvas_rect,
                                    allow_upscale,
                                    ppp,
                                );
                                let prog_seq = crate::reconstruct::RECONSTRUCT_SEQ_BIT
                                    | ((prog.done as u64) << 32)
                                    | (frame.seq & 0xFFFF_FFFF);
                                ai_overlay = Some((
                                    prog_seq,
                                    partial.clone(),
                                    ov_quad,
                                    phys_scale / sf,
                                    None,
                                ));
                            }
                        }
                    } else if self.compare_active && !self.compare_hold_original {
                        if let Some(res) = self
                            .reconstruct
                            .active()
                            .filter(|r| r.frame_seq == frame.seq)
                        {
                            let [rx, ry, rw, rh] = res.roi;
                            let sf = (res.image.width() as f32 / rw.max(1) as f32).max(1.0);
                            let ov_quad = self.viewport.sub_quad(
                                content,
                                vec2(rx as f32, ry as f32),
                                vec2((rx + rw) as f32, (ry + rh) as f32),
                                canvas_rect,
                                allow_upscale,
                                ppp,
                            );
                            let wipe_x = if self.compare_wipe_mode {
                                Some(
                                    canvas_rect.left()
                                        + canvas_rect.width() * self.compare_wipe_frac.clamp(0.02, 0.98),
                                )
                            } else {
                                None
                            };
                            ai_overlay = Some((
                                res.seq,
                                res.image.clone(),
                                ov_quad,
                                phys_scale / sf,
                                wipe_x,
                            ));
                        }
                    } else if self.filter_mode == FilterMode::SharpLanczos && !self.compare_active {
                        match self.settings.video_enhance_mode {
                            VideoEnhanceMode::Off => {}
                            VideoEnhanceMode::GpuRestore => {
                                video_enable_fsr = true;
                                video_restore_strength = self.settings.video_restore_strength;
                            }
                            VideoEnhanceMode::AiRealtime => {
                                if matches!(self.ai_upscaler.download_status(), DownloadStatus::Idle)
                                {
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
                                                        None,
                                                    ));
                                                }
                                            }
                                            if ai_overlay.is_none() {
                                                video_enable_fsr = true;
                                                video_restore_strength =
                                                    self.settings.video_restore_strength;
                                            }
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
                                                ai_overlay = self.update_cropped_ai_overlay(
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
                                            }
                                        } else {
                                            video_enable_fsr = true;
                                            video_restore_strength =
                                                self.settings.video_restore_strength;
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                _ => {}
            }

            let show_live_scrub = item.is_video()
                && self.scrub_pos.is_some()
                && self.settings.scrub_live_canvas
                && self.scrub_live_preview.is_some();

            if show_live_scrub {
                if let Some(pf) = &self.scrub_live_preview {
                    let painter = ui.painter_at(canvas_rect);
                    theme::paint_rotated_texture(&painter, pf.texture.id(), quad, Color32::WHITE);
                }
            } else if let Some(renderer) = &self.gl_renderer {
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
                                if let Some((ai_seq, ai_img, ai_quad, ai_phys, wipe_x)) =
                                    &ai_overlay
                                {
                                    r.draw_ai_overlay_with_wipe(
                                        gl_painter.gl(),
                                        &info,
                                        *ai_quad,
                                        *ai_phys,
                                        sharpness,
                                        bg_linear,
                                        *ai_seq,
                                        ai_img,
                                        *wipe_x,
                                    );
                                }
                            }
                            ActiveMedia::Video { frame, .. } => {
                                if let Some((ai_seq, ai_img, ai_quad, ai_phys, wipe_x)) =
                                    &ai_overlay
                                {
                                    let is_full_realtime = *ai_seq >= (1u64 << 63) && wipe_x.is_none();
                                    if !is_full_realtime {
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
                                    r.draw_ai_overlay_with_wipe(
                                        gl_painter.gl(),
                                        &info,
                                        *ai_quad,
                                        *ai_phys,
                                        sharpness,
                                        bg_linear,
                                        *ai_seq,
                                        ai_img,
                                        *wipe_x,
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
        } else if let Some((msg, is_err)) = status_msg {
            let color = if is_err { theme::DANGER } else { theme::TEXT_MID };
            ui.painter_at(canvas_rect).text(
                canvas_rect.center(),
                egui::Align2::CENTER_CENTER,
                msg,
                egui::FontId::proportional(15.0),
                color,
            );
        }

        // Sleek floating side arrows (only appear near left/right edge or on hover)
        if self.filtered_indices.len() > 1 && canvas_rect.width() > 360.0 {
            let arrow_size = vec2(40.0, 72.0);
            let left_rect = Rect::from_center_size(
                pos2(canvas_rect.left() + 28.0, canvas_rect.center().y),
                arrow_size,
            );
            let right_rect = Rect::from_center_size(
                pos2(canvas_rect.right() - 28.0, canvas_rect.center().y),
                arrow_size,
            );
            let mut go_prev = false;
            let mut go_next = false;

            if hud_alpha > 0.05 {
                let p_pos = ctx.pointer_hover_pos();
                for (is_right, r, tip, id_tag) in [
                    (false, left_rect, t.prev_tip, "studio_nav_prev"),
                    (true, right_rect, t.next_tip, "studio_nav_next"),
                ] {
                    let near = p_pos.is_some_and(|p| r.expand(56.0).contains(p));
                    let edge_alpha = ctx.animate_bool_with_time(Id::unique(id_tag), near, 0.14);
                    if edge_alpha > 0.02 || near {
                        egui::Area::new(Id::unique(id_tag))
                            .order(Order::Middle)
                            .fixed_pos(r.min)
                            .show(ctx, |ui| {
                                ui.multiply_opacity((edge_alpha * 0.9 + 0.15).min(1.0) * hud_alpha);
                                let (ar, resp) = ui.allocate_exact_size(arrow_size, Sense::click());
                                if resp.hovered() {
                                    ctx.set_cursor_icon(CursorIcon::PointingHand);
                                }
                                let bg = if resp.hovered() {
                                    theme::SURFACE_3
                                } else {
                                    theme::GLASS_FILL
                                };
                                ui.painter().rect(
                                    ar,
                                    CornerRadius::same(12),
                                    bg,
                                    Stroke::new(1.0, theme::HAIRLINE_STRONG),
                                    StrokeKind::Inside,
                                );
                                theme::paint_icon(
                                    ui.painter(),
                                    Rect::from_center_size(ar.center(), vec2(20.0, 20.0)),
                                    if is_right {
                                        Icon::ChevronRight
                                    } else {
                                        Icon::ChevronLeft
                                    },
                                    theme::TEXT_HI,
                                );
                                if resp.on_hover_text(tip).clicked() {
                                    if is_right {
                                        go_next = true;
                                    } else {
                                        go_prev = true;
                                    }
                                }
                            });
                    }
                }
            }
            if go_prev {
                self.step_prev(ctx);
            } else if go_next {
                self.step_next(ctx);
            }
        }

        // Video HUD / Image Toolbar / Reconstruction Overlays / Perf Overlay
        if item.is_video() {
            let mut hud_act = HudActions::default();
            if self.video_player.as_ref().is_some_and(|vp| vp.error.is_none() || vp.is_ready()) {
                let rec_plan = self.current_reconstruct_plan(ppp);
                let models_ready = self
                    .ai_upscaler
                    .is_model_installed(reconstruct::RECONSTRUCT_DIFFUSION_MODEL)
                    || self
                        .ai_upscaler
                        .is_model_installed(reconstruct::RECONSTRUCT_QUALITY_MODEL)
                    || self
                        .ai_upscaler
                        .is_model_installed(reconstruct::RECONSTRUCT_FAST_MODEL);
                let downloading_any = !matches!(
                    self.ai_upscaler.download_status(),
                    DownloadStatus::Idle | DownloadStatus::Error { .. }
                );
                let v_installed = self
                    .ai_upscaler
                    .is_model_installed(self.settings.video_ai_model);
                let rec_prog = self.reconstruct.progress().cloned();
                let rec_busy = self.reconstruct.is_busy();
                let has_cmp = self.reconstruct.active().is_some();

                let mut sb_stats = self.scrub_preview.stats();
                let sb_frac = self.scrub_preview.storyboard_fraction();
                let latest_prev = if let Some(ht) = self.scrub_hover_t {
                    self.scrub_preview.request(
                        ht,
                        (canvas_rect.width() - 120.0).max(200.0) * ppp,
                        (240.0 * ppp).round() as u32,
                    )
                } else {
                    None
                };

                if let Some(vp) = &self.video_player {
                    let mut hs = HudState {
                        lang: self.lang,
                        t: &t,
                        canvas_rect,
                        alpha: hud_alpha,
                        playing: vp.is_playing(),
                        pos_secs: vp.position(),
                        duration: vp.duration(),
                        video_dims: vp.out_dimensions(),
                        storyboard_frac: sb_frac,
                        scrub_stats: &mut sb_stats,
                        preview_card_anim: &mut self.preview_card_anim,
                        scrub_pos: &mut self.scrub_pos,
                        scrub_hover_t: &mut self.scrub_hover_t,
                        latest_preview: latest_prev.as_ref(),
                        show_remaining: &mut self.hud_show_remaining,
                        speed: vp.speed,
                        muted: self.video_muted,
                        volume: self.video_volume,
                        looping: self.video_loop,
                        fullscreen: self.fullscreen,
                        settings: &mut self.settings,
                        filter_mode: &mut self.filter_mode,
                        video_ai_backend: self.video_ai.active_backend(),
                        video_ai_ms: self.video_ai.last_ms(),
                        video_ai_installed: v_installed,
                        downloading_any,
                        reconstruct_busy: rec_busy,
                        reconstruct_progress: rec_prog.as_ref(),
                        reconstruct_plan: &rec_plan,
                        reconstruct_models_ready: models_ready,
                        has_compare: has_cmp,
                        compare_active: self.compare_active,
                    };
                    hud_act = hud::render_video_hud(ctx, &mut hs);
                }
                if hud_act.interact_active {
                    *hud_interact_out = true;
                }
                self.apply_hud_actions(hud_act, ctx);
            }

            if self.reconstruct.is_busy() {
                if hud::render_reconstruct_progress_overlay(
                    ctx,
                    canvas_rect,
                    &t,
                    self.reconstruct.progress(),
                    hud_alpha > 0.1,
                ) {
                    self.reconstruct.cancel();
                }
            } else if self.compare_active {
                if let Some(res) = self.reconstruct.active().cloned() {
                    let cmp_act: CompareOverlayActions = hud::render_compare_overlay(
                        ctx,
                        canvas_rect,
                        &t,
                        &res,
                        self.compare_wipe_mode,
                        &mut self.compare_wipe_frac,
                        self.compare_hold_original,
                        hud_alpha > 0.1,
                    );
                    if let Some(m) = cmp_act.set_reconstruct_mode {
                        self.settings.reconstruct_mode = m;
                        self.settings.save();
                        self.trigger_reconstruct(ctx);
                    }
                    if cmp_act.toggle_wipe {
                        self.compare_wipe_mode = !self.compare_wipe_mode;
                    }
                    if cmp_act.save_png {
                        self.save_current_or_reconstructed_png(ctx);
                    }
                    if cmp_act.discard {
                        self.compare_active = false;
                    }
                }
            }
        } else {
            // Image floating bottom-right toolbar
            let mut img_act = hud::render_image_toolbar(
                ctx,
                canvas_rect,
                hud_alpha,
                &t,
                self.lang,
                self.viewport.mode,
                image_phys_scale,
                &mut self.filter_mode,
                &mut self.settings,
            );
            if img_act.interact_active {
                *hud_interact_out = true;
            }
            img_act.video_enhance_changed = false;
            self.apply_hud_actions(img_act, ctx);
        }

        if self.show_perf_overlay {
            let ql = self.video_player.as_ref().map(|v| v.queue_len()).unwrap_or(0);
            let lf = self
                .video_player
                .as_ref()
                .map(|v| v.late_frames())
                .unwrap_or(0);
            let backend = self
                .reconstruct
                .active_backend()
                .or_else(|| self.video_ai.active_backend())
                .or_else(|| self.ai_upscaler.active_backend());
            hud::render_perf_overlay(
                ctx,
                canvas_rect,
                &self.scrub_preview.stats(),
                ql,
                lf,
                backend,
            );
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
    ) -> Option<AiOverlayDraw> {
        if !matches!(self.ai_upscaler.download_status(), DownloadStatus::Idle) {
            return None;
        }
        let mpath = ai_upscaler::model_path(model)
            .filter(|p| ai_upscaler::is_model_installed_at(p))?;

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

        self.ai_upscaler
            .current_crop()
            .filter(|c| c.frame_id == frame_id && c.model == model)
            .map(|crop| {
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
                (
                    crop.seq,
                    crop.image.clone(),
                    ai_quad,
                    phys_scale / scale_factor,
                    None,
                )
            })
    }

    fn apply_settings_actions(&mut self, act: SettingsActions, ctx: &egui::Context) {
        if act.settings_changed {
            self.settings.save();
        }
        if act.image_ai_changed {
            if self.settings.upscale_mode != UpscaleMode::Off {
                self.filter_mode = FilterMode::SharpLanczos;
            }
            self.ai_upscaler.clear_cache();
            self.last_ai_view_sig = None;
        }
        if act.video_ai_changed {
            if self.settings.video_enhance_mode != VideoEnhanceMode::Off {
                self.filter_mode = FilterMode::SharpLanczos;
            }
            self.video_ai.clear();
            self.last_video_ai_seq = 0;
        }
        if act.scrub_changed {
            if let Some(vp) = &self.video_player {
                if let Some(info) = &vp.info {
                    self.scrub_preview.open_video(
                        vp.path.clone(),
                        info,
                        vp.opened_at(),
                        self.settings.scrub_density,
                        self.settings.scrub_disk_cache,
                    );
                }
            }
        }
        if let Some(m) = act.auto_download_if_missing {
            self.maybe_auto_download(m, ctx);
        }
        if let Some(m) = act.start_download {
            self.ai_upscaler.start_download(m, ctx);
        }
        if act.cancel_download {
            self.reconstruct_dl_queue.clear();
            self.ai_upscaler.cancel_download();
        }
        if let Some(m) = act.delete_model {
            if m == AiModelId::FluxImg2Img {
                self.reconstruct.release_memory();
            }
            let _ = self.ai_upscaler.delete_model(m);
            self.video_ai.clear();
            self.last_video_ai_seq = 0;
            self.last_ai_view_sig = None;
        }
        if act.release_ai_vram {
            self.reconstruct.release_memory();
            self.video_ai.clear();
            self.ai_upscaler.clear_cache();
            self.toasts
                .push(self.lang.t().release_vram_done, ToastKind::Info);
        }
        if act.open_models_folder {
            if let Some(dir) = ai_upscaler::models_dir() {
                let _ = std::fs::create_dir_all(&dir);
                let _ = Command::new("explorer").arg(&dir).spawn();
            }
        }
        if let Some(l) = act.set_language {
            self.set_language(l);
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
        self.reconstruct.poll();
        self.pump_download_queue(&ctx);

        if let Some((model, measured_ms)) = self.reconstruct.take_calibration() {
            self.settings.update_ms_per_tile_ema(model, measured_ms);
            self.settings.save();
            if self.reconstruct.active().is_some() {
                self.compare_active = true;
                self.compare_wipe_mode = true;
            }
        }
        if let Some(err) = self.reconstruct.take_error() {
            self.toasts.push(err, ToastKind::Error);
        }
        while let Ok(res) = self.save_png_rx.try_recv() {
            let t = self.lang.t();
            match res {
                Ok(p) => {
                    let name = p
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("reconstructed.png");
                    self.toasts
                        .push(format!("{}: {name}", t.saved_png_prefix), ToastKind::Success);
                }
                Err(e) => self
                    .toasts
                    .push(format!("{}: {e}", t.save_failed_prefix), ToastKind::Error),
            }
        }

        self.thumbnails.begin_frame();
        if let Some(vp) = &mut self.video_player {
            vp.update(&ctx);
            if let Some(info) = &vp.info {
                if self.scrub_video_opened.as_deref() != Some(vp.path.as_path()) {
                    self.scrub_video_opened = Some(vp.path.clone());
                    self.thumbnails.set_duration(&vp.path, info.duration);
                    self.scrub_preview.open_video(
                        vp.path.clone(),
                        info,
                        vp.opened_at(),
                        self.settings.scrub_density,
                        self.settings.scrub_disk_cache,
                    );
                }
            }
            self.scrub_preview.poll(
                vp.is_playing(),
                self.scrub_pos.is_some(),
                vp.first_frame_at(),
                vp.queue_len(),
            );

            // Pause prewarm after >= 700 ms paused if installed & enabled.
            if vp.is_playing() {
                self.paused_since = None;
                self.last_paused_frame_seq = 0;
            } else if let Some(frame) = vp.current_frame() {
                let seq = frame.seq;
                if self.last_paused_frame_seq != seq {
                    self.last_paused_frame_seq = seq;
                    self.reconstruct.restore_for_frame(seq);
                    self.compare_active = false;
                }
                let ps = *self.paused_since.get_or_insert_with(Instant::now);
                if self.settings.reconstruct_prewarm
                    && !self.reconstruct.is_busy()
                    && ps.elapsed() >= Duration::from_millis(700)
                {
                    let flux_ready = self
                        .ai_upscaler
                        .is_model_installed(reconstruct::RECONSTRUCT_DIFFUSION_MODEL);
                    let plan = reconstruct::plan_reconstruction(
                        frame.width,
                        frame.height,
                        None,
                        &self.settings,
                        flux_ready,
                    );
                    if plan.model != AiModelId::FluxImg2Img {
                        self.reconstruct.maybe_prewarm(plan.model);
                    }
                } else if self.settings.reconstruct_prewarm
                    && ps.elapsed() < Duration::from_millis(700)
                {
                    ctx.request_repaint_after(
                        Duration::from_millis(710).saturating_sub(ps.elapsed()),
                    );
                }
            }
        }

        // Update activity tracking for immersive auto-hide.
        let user_moved_or_acted = ctx.input(|i| {
            i.pointer.delta().length_sq() > 0.25
                || i.pointer.any_down()
                || i.smooth_scroll_delta.length_sq() > 0.1
                || !i.events.is_empty()
        });
        if user_moved_or_acted {
            self.last_activity = Instant::now();
        }

        self.handle_drag_and_drop(&ctx);
        self.handle_shortcuts(&ctx);
        self.tick_slideshow(&ctx);

        let playing = self.video_player.as_ref().is_some_and(|vp| vp.is_playing());
        let idle_secs = self.last_activity.elapsed().as_secs_f32();
        let screen = ctx.viewport_rect();
        let near_edge = self.fullscreen
            && ctx.pointer_hover_pos().is_some_and(|p| {
                p.y <= screen.top() + 64.0 || p.y >= screen.bottom() - 96.0
            });
        let popups_open = Popup::is_any_open(&ctx) || self.show_settings || self.pending_delete.is_some();
        let want_hud = !playing
            || idle_secs < 2.0
            || self.scrub_pos.is_some()
            || popups_open
            || near_edge;
        let hud_alpha = ctx.animate_bool_with_time(Id::unique("studio_hud_alpha"), want_hud, 0.18);
        let want_fs_chrome =
            !playing || idle_secs < 2.0 || popups_open || near_edge;
        let fs_alpha =
            ctx.animate_bool_with_time(Id::unique("studio_fs_alpha"), want_fs_chrome, 0.18);

        if playing && idle_secs < 2.05 {
            ctx.request_repaint_after(Duration::from_secs_f32((2.05 - idle_secs).max(0.05)));
        }

        let dir_name = self
            .current_dir
            .as_ref()
            .and_then(|d| d.file_name().or_else(|| d.components().next_back().map(|c| c.as_os_str())))
            .map(|s| s.to_string_lossy().into_owned());
        let cur_item_opt = self.current_item().cloned();
        let file_name = cur_item_opt.as_ref().map(|i| i.name.clone());

        let t = self.lang.t();
        if !self.fullscreen {
            let mut tb_state = TopBarState {
                lang: self.lang,
                t: &t,
                dir_name: dir_name.clone(),
                file_name: file_name.clone(),
                selected_idx: self.selected_idx,
                total_items: self.filtered_indices.len(),
                view_mode: &mut self.view_mode,
                filter: &mut self.filter,
                sort_key: &mut self.sort_key,
                sort_asc: &mut self.sort_asc,
                recursive: &mut self.recursive,
                search_query: &mut self.search_query,
                search_open: &mut self.search_open,
                focus_search_next: &mut self.focus_search_next,
                jump_input: &mut self.jump_input,
                jump_editing: &mut self.jump_editing,
                focus_jump_next: &mut self.focus_jump_next,
                slideshow: &mut self.slideshow,
                slideshow_secs: &mut self.slideshow_secs,
                show_filmstrip: &mut self.show_filmstrip,
                show_info: &mut self.show_info,
                fullscreen: self.fullscreen,
                has_current: cur_item_opt.is_some(),
            };
            let tb_act = top_bar::render_top_bar(ui, &ctx, &mut tb_state);
            self.apply_top_bar_actions(tb_act, &ctx);

            if self.view_mode == ViewMode::Viewer
                && self.show_filmstrip
                && !self.filtered_indices.is_empty()
            {
                let f_out = filmstrip::render_filmstrip_panel(
                    ui,
                    &ctx,
                    &self.all_items,
                    &self.filtered_indices,
                    self.selected_idx,
                    &mut self.filmstrip_scroll_to_selected,
                    &mut self.thumbnails,
                );
                if let Some(clicked) = f_out.clicked_idx {
                    self.select_index(clicked, &ctx, false);
                }
            }

            let loaded_img = cur_item_opt
                .as_ref()
                .filter(|i| i.is_image())
                .and_then(|i| self.image_loader.get(&i.path));
            let empty_exif: Vec<(ExifField, String)> = Vec::new();
            let d_act = info_drawer::render_info_drawer(
                ui,
                &ctx,
                &mut self.show_info,
                self.lang,
                &t,
                cur_item_opt.as_ref(),
                self.selected_idx,
                self.filtered_indices.len(),
                loaded_img.as_deref(),
                self.video_player.as_ref(),
                self.filter_mode,
                &self.settings,
                self.ai_upscaler.active_backend(),
                self.video_ai.active_backend(),
                &empty_exif,
                exif_info::read_exif,
                &mut self.exif_cache,
            );
            if d_act.close {
                self.show_info = false;
            }
            if d_act.copy_path {
                if let Some(it) = &cur_item_opt {
                    ctx.copy_text(it.path.to_string_lossy().into_owned());
                    self.toasts.push(t.path_copied, ToastKind::Success);
                }
            }
            if d_act.show_in_explorer {
                if let Some(it) = &cur_item_opt {
                    let arg = format!("/select,{}", it.path.display());
                    let _ = Command::new("explorer").arg(arg).spawn();
                }
            }
            if d_act.request_delete {
                self.request_delete_current(&ctx);
            }
        }

        // Central Panel (Viewer Canvas or Gallery)
        let mut hud_interact = false;
        egui::CentralPanel::default()
            .frame(theme::canvas_frame())
            .show(ui, |ui| match self.view_mode {
                ViewMode::Viewer => {
                    self.render_viewer(ui, &ctx, hud_alpha, &mut hud_interact);
                }
                ViewMode::Gallery => {
                    let mut clear_filters_req = false;
                    let mut open_folder_req = false;
                    let mut open_file_req = false;
                    let cur_dir_clone = self.current_dir.clone();
                    let any_items = !self.all_items.is_empty();
                    let scanning = self.scanning;

                    let g_act = gallery::render_gallery(
                        ui,
                        self.lang,
                        &t,
                        &self.all_items,
                        &self.filtered_indices,
                        self.selected_idx,
                        &mut self.filter,
                        &mut self.sort_key,
                        &mut self.sort_asc,
                        &mut self.gallery_thumb_size,
                        &mut self.thumbnails,
                        |ui, empty_rect| {
                            let ea = empty_state::render_empty_state(
                                ui,
                                empty_rect,
                                &t,
                                scanning,
                                cur_dir_clone.as_deref(),
                                any_items,
                            );
                            clear_filters_req = ea.clear_filters;
                            open_folder_req = ea.open_folder;
                            open_file_req = ea.open_file;
                        },
                    );
                    if let Some(idx) = g_act.clicked_idx {
                        self.select_index(idx, &ctx, false);
                        self.view_mode = ViewMode::Viewer;
                    }
                    if g_act.back_to_viewer {
                        self.view_mode = ViewMode::Viewer;
                    }
                    if g_act.filter_changed || clear_filters_req {
                        if clear_filters_req {
                            self.filter = Filter::All;
                            self.search_query.clear();
                        }
                        let keep = self.current_item().map(|i| i.path.clone());
                        self.rebuild_filtered(keep.as_deref(), &ctx);
                    }
                    if g_act.sort_changed {
                        self.resort_items(&ctx);
                    }
                    if open_folder_req {
                        self.open_folder_dialog(&ctx);
                    }
                    if open_file_req {
                        self.open_file_dialog(&ctx);
                    }
                }
            });

        if hud_interact {
            self.last_activity = Instant::now();
        }

        // Fullscreen floating auto-hiding overlays
        if self.fullscreen {
            let mut tb_state = TopBarState {
                lang: self.lang,
                t: &t,
                dir_name,
                file_name,
                selected_idx: self.selected_idx,
                total_items: self.filtered_indices.len(),
                view_mode: &mut self.view_mode,
                filter: &mut self.filter,
                sort_key: &mut self.sort_key,
                sort_asc: &mut self.sort_asc,
                recursive: &mut self.recursive,
                search_query: &mut self.search_query,
                search_open: &mut self.search_open,
                focus_search_next: &mut self.focus_search_next,
                jump_input: &mut self.jump_input,
                jump_editing: &mut self.jump_editing,
                focus_jump_next: &mut self.focus_jump_next,
                slideshow: &mut self.slideshow,
                slideshow_secs: &mut self.slideshow_secs,
                show_filmstrip: &mut self.show_filmstrip,
                show_info: &mut self.show_info,
                fullscreen: self.fullscreen,
                has_current: cur_item_opt.is_some(),
            };
            let tb_act = top_bar::render_fullscreen_top_overlay(&ctx, fs_alpha, &mut tb_state);
            self.apply_top_bar_actions(tb_act, &ctx);

            if self.view_mode == ViewMode::Viewer
                && self.show_filmstrip
                && !self.filtered_indices.is_empty()
                && !cur_item_opt.as_ref().is_some_and(|i| i.is_video())
            {
                let f_out = filmstrip::render_fullscreen_filmstrip_overlay(
                    &ctx,
                    fs_alpha,
                    &self.all_items,
                    &self.filtered_indices,
                    self.selected_idx,
                    &mut self.filmstrip_scroll_to_selected,
                    &mut self.thumbnails,
                );
                if let Some(clicked) = f_out.clicked_idx {
                    self.select_index(clicked, &ctx, false);
                }
            }
        }

        // Settings Modal
        let s_act = settings::render_settings_modal(
            &ctx,
            &mut self.show_settings,
            &mut self.settings_tab,
            self.lang,
            &t,
            &mut self.settings,
            &self.ai_upscaler.download_status(),
            self.ai_upscaler.active_backend(),
            self.video_ai.active_backend(),
            self.video_ai.last_ms(),
            self.reconstruct.active_backend(),
        );
        self.apply_settings_actions(s_act, &ctx);

        // Delete Confirmation Modal
        if let Some(del_item) = self.pending_delete.clone() {
            match settings::render_delete_modal(
                &ctx,
                &t,
                &del_item,
                &mut self.settings.skip_delete_confirm,
            ) {
                DeleteConfirmOutcome::Confirm => {
                    self.pending_delete = None;
                    self.settings.save();
                    self.perform_delete(del_item, &ctx);
                }
                DeleteConfirmOutcome::Cancel => {
                    self.pending_delete = None;
                }
                DeleteConfirmOutcome::None => {}
            }
        }

        // Drag-and-drop full-window overlay
        if !ctx.input(|i| i.raw.hovered_files.is_empty()) {
            let screen = ctx.viewport_rect();
            egui::Area::new(Id::unique("studio_drop_overlay"))
                .order(Order::Foreground)
                .fixed_pos(screen.min)
                .show(&ctx, |ui| {
                    let painter = ui.painter();
                    painter.rect_filled(screen, CornerRadius::ZERO, Color32::from_black_alpha(180));
                    painter.rect_stroke(
                        screen.shrink(16.0),
                        CornerRadius::same(16),
                        Stroke::new(2.0, theme::ACCENT),
                        StrokeKind::Inside,
                    );
                    painter.text(
                        screen.center(),
                        egui::Align2::CENTER_CENTER,
                        t.drop_overlay_msg,
                        theme::font_semibold(22.0),
                        theme::TEXT_HI,
                    );
                });
        }

        // Toast notifications (bottom-center cleanly above HUD or bottom edge)
        let toast_bottom = if cur_item_opt.as_ref().is_some_and(|i| i.is_video()) {
            116.0
        } else if self.show_filmstrip && !self.fullscreen {
            FILMSTRIP_H + 20.0
        } else {
            24.0
        };
        self.toasts.show(&ctx, toast_bottom);
    }

    fn on_exit(&mut self, gl: Option<&eframe::glow::Context>) {
        self.stop_video();
        self.scrub_preview.shutdown();
        self.reconstruct.shutdown();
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
        self.scrub_preview.shutdown();
        self.reconstruct.shutdown();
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
        srgb_u8_to_linear(theme::CANVAS.r()),
        srgb_u8_to_linear(theme::CANVAS.g()),
        srgb_u8_to_linear(theme::CANVAS.b()),
    ]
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
