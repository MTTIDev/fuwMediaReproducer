//! Main `eframe::App` wiring state, media pipelines, shortcuts, and studio UI.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crossbeam_channel::{unbounded, Receiver, Sender};
use eframe::egui::{
    self, pos2, vec2, Color32, CornerRadius, CursorIcon, Id, Key, Order, PointerButton, Popup,
    Rect, Sense, Stroke, StrokeKind, TextureOptions, Vec2,
};
use image::RgbaImage;

use crate::exif_info::{self, ExifField};
use crate::ffmpeg;
use crate::gl_renderer::{FilterMode, MediaGlRenderer};
use crate::i18n::{self, Language};
use crate::image_loader::{decode_file, to_color_image, DecodedImage, ImageLoader};
use crate::media::{
    filter_indices, format_time_ms, sort_items, spawn_scan, Filter, MediaItem, MediaKind,
    ScanResult, SortKey, IMAGE_EXTENSIONS, VIDEO_EXTENSIONS,
};
use crate::scrub_preview::{PreviewFrame, ScrubPreviewManager};
use crate::settings::{
    AppSettings, ImageFilterPref, ImageOpenZoom, ThemeMode, VideoEnhanceMode,
};
use crate::theme::{self, Icon};
use crate::thumbnails::ThumbnailManager;
use crate::ui::empty_state;
use crate::ui::filmstrip::{self, FILMSTRIP_H};
use crate::ui::gallery;
use crate::ui::hud::{self, HudActions, HudState};
use crate::ui::info_drawer;
use crate::ui::seek_bar::PreviewCardAnimState;
use crate::ui::settings::{self, DeleteConfirmOutcome, SettingsActions};
use crate::ui::setup_modal::{self, SetupModalAction, SetupModalState};
use crate::ui::toasts::{ToastKind, ToastManager};
use crate::ui::top_bar::{self, TopBarState};
use crate::ui::{SettingsTab, ViewMode};
use crate::video_player::{ColorMatrix, ColorRange, FrameFormat, VideoFrame, VideoInfo, VideoPlayer};
use crate::viewport::Viewport;
use crate::win_install;
use crate::win_job;

pub enum EarlyLaunch {
    None,
    Image {
        path: PathBuf,
        rx: Receiver<Result<DecodedImage, String>>,
    },
    Video {
        path: PathBuf,
        probe_rx: Receiver<Result<VideoInfo, String>>,
        audio_rx: Receiver<Option<rodio::MixerDeviceSink>>,
    },
}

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
    show_setup_modal: bool,
    setup_modal_state: SetupModalState,
    settings_tab: SettingsTab,
    fullscreen: bool,

    settings: AppSettings,
    scrub_preview: ScrubPreviewManager,

    save_png_tx: Sender<Result<PathBuf, String>>,
    save_png_rx: Receiver<Result<PathBuf, String>>,

    gallery_thumb_size: f32,

    // Folder scanner state & active media tracking
    scan_generation: u64,
    scan_rx: Option<Receiver<ScanResult>>,
    scanning: bool,
    pending_select_path: Option<PathBuf>,
    active_path: Option<PathBuf>,
    early_img_rx: Option<(PathBuf, Receiver<Result<DecodedImage, String>>)>,
    early_audio_rx: Option<Receiver<Option<rodio::MixerDeviceSink>>>,

    // Media loaders, caches & GPU renderer
    image_loader: ImageLoader,
    thumbnails: ThumbnailManager,
    gl_renderer: Option<Arc<Mutex<MediaGlRenderer>>>,
    pending_gl_release_image: bool,
    pending_gl_release_video: bool,
    pending_apply_open_zoom: bool,
    fallback_tex: Option<(u64, egui::TextureHandle)>,
    filter_mode: FilterMode,
    anim_started: Instant,
    exif_cache: Option<(PathBuf, Vec<(ExifField, String)>)>,

    // Video playback, scrubbing & audio device (initialized lazily)
    audio_sink: Option<rodio::MixerDeviceSink>,
    video_player: Option<VideoPlayer>,
    scrub_video_opened: Option<PathBuf>,
    video_volume: f32,
    video_muted: bool,
    video_loop: bool,
    video_speed: f32,
    scrub_pos: Option<f64>,
    scrub_was_playing: bool,
    scrub_live_preview: Option<PreviewFrame>,
    canvas_scrub_active: bool,
    canvas_scrub_anchor_t: f64,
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
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        initial_path: Option<PathBuf>,
        early: EarlyLaunch,
        force_setup: bool,
    ) -> Self {
        let settings = AppSettings::load();
        let show_setup_modal =
            win_install::should_show_first_run_setup(&settings, initial_path.is_some(), force_setup);
        theme::apply_theme(&cc.egui_ctx, settings.theme_mode);
        let pal = theme::palette();
        win_job::init_titlebar(cc, pal.is_dark, pal.base_rgb, pal.text_hi_rgb);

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

        let mut image_loader = ImageLoader::new(ctx, 2, max_image_side);
        let thumbnails = ThumbnailManager::new(ctx, ffmpeg::available());
        let lang = i18n::load_saved();
        let scrub_preview = ScrubPreviewManager::new(ctx);
        let (save_png_tx, save_png_rx) = unbounded();

        let mut early_img_rx = None;
        let mut early_audio_rx = None;
        let mut early_probe = None;
        match early {
            EarlyLaunch::None => {}
            EarlyLaunch::Image { path, rx } => match rx.try_recv() {
                Ok(res) => image_loader.inject_decoded(path, res),
                Err(crossbeam_channel::TryRecvError::Empty) => {
                    early_img_rx = Some((path, rx));
                }
                Err(crossbeam_channel::TryRecvError::Disconnected) => {}
            },
            EarlyLaunch::Video {
                path,
                probe_rx,
                audio_rx,
            } => {
                early_audio_rx = Some(audio_rx);
                early_probe = Some((path, probe_rx));
            }
        }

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
            show_filmstrip: settings.show_filmstrip,
            show_info: false,
            show_settings: false,
            show_setup_modal,
            setup_modal_state: SetupModalState::Prompt,
            settings_tab: SettingsTab::General,
            fullscreen: false,

            slideshow_secs: settings.slideshow_secs,
            filter_mode: match settings.image_filter {
                ImageFilterPref::SharpLanczos => FilterMode::SharpLanczos,
                ImageFilterPref::PixelNearest => FilterMode::PixelNearest,
            },
            settings,
            scrub_preview,

            save_png_tx,
            save_png_rx,

            gallery_thumb_size: 184.0,

            scan_generation: 0,
            scan_rx: None,
            scanning: false,
            pending_select_path: None,
            active_path: None,
            early_img_rx,
            early_audio_rx,

            image_loader,
            thumbnails,
            gl_renderer,
            pending_gl_release_image: false,
            pending_gl_release_video: false,
            pending_apply_open_zoom: true,
            fallback_tex: None,
            anim_started: Instant::now(),
            exif_cache: None,

            audio_sink: None,
            video_player: None,
            scrub_video_opened: None,
            video_volume: 1.0,
            video_muted: false,
            video_loop: false,
            video_speed: 1.0,
            scrub_pos: None,
            scrub_was_playing: false,
            scrub_live_preview: None,
            canvas_scrub_active: false,
            canvas_scrub_anchor_t: 0.0,
            preview_card_anim: PreviewCardAnimState::default(),
            hud_show_remaining: false,

            viewport: Viewport::default(),
            last_canvas_size: vec2(1000.0, 600.0),

            jump_input: String::new(),
            jump_editing: false,
            focus_jump_next: false,
            filmstrip_scroll_to_selected: false,

            slideshow: false,
            slideshow_tick: Instant::now(),

            pending_delete: None,

            last_activity: Instant::now(),
            show_perf_overlay: false,
            toasts: ToastManager::default(),
            last_title: String::from("fuwMediaReproducer"),
        };

        if let Some(path) = initial_path {
            app.open_path_with_early(path, early_probe, ctx);
        }

        app
    }

    fn ensure_audio_sink(&mut self) -> Option<rodio::mixer::Mixer> {
        if self.audio_sink.is_none() {
            let had_early = self.early_audio_rx.is_some();
            if let Some(rx) = &self.early_audio_rx {
                match rx.try_recv() {
                    Ok(sink) => {
                        self.early_audio_rx = None;
                        self.audio_sink = sink;
                    }
                    Err(crossbeam_channel::TryRecvError::Empty) => return None,
                    Err(crossbeam_channel::TryRecvError::Disconnected) => {
                        self.early_audio_rx = None;
                    }
                }
            }
            if !had_early && self.audio_sink.is_none() {
                let mut sink = rodio::DeviceSinkBuilder::open_default_sink().ok();
                if let Some(s) = &mut sink {
                    s.log_on_drop(false);
                }
                self.audio_sink = sink;
            }
        }
        self.audio_sink.as_ref().map(|s| s.mixer().clone())
    }

    fn apply_theme_mode(&mut self, ctx: &egui::Context, mode: ThemeMode) {
        self.settings.theme_mode = mode;
        theme::apply_visuals(ctx, mode);
        let p = theme::palette();
        win_job::apply_window_theme(p.is_dark, p.base_rgb, p.text_hi_rgb);
        self.settings.save();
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
        self.scrub_was_playing = false;
        self.scrub_live_preview = None;
        self.canvas_scrub_active = false;
        self.canvas_scrub_anchor_t = 0.0;
        self.preview_card_anim.reset();
    }

    fn open_path(&mut self, path: PathBuf, ctx: &egui::Context) {
        self.open_path_with_early(path, None, ctx);
    }

    fn open_path_with_early(
        &mut self,
        path: PathBuf,
        early_probe: Option<(PathBuf, Receiver<Result<VideoInfo, String>>)>,
        ctx: &egui::Context,
    ) {
        if path.is_dir() {
            self.start_scan(path, None, ctx);
        } else if path.is_file() {
            let Some(kind) = crate::media::classify(&path) else {
                self.toasts.push(self.lang.t().path_not_found, ToastKind::Error);
                return;
            };
            let Some(parent) = path.parent() else {
                return;
            };
            self.start_scan(parent.to_path_buf(), Some(path.clone()), ctx);

            // Seed single-file entry immediately so double-clicked files start decoding/playing
            // before the background folder walk completes.
            if self.all_items.is_empty() {
                let meta = std::fs::metadata(&path).ok();
                let item = MediaItem {
                    name: path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("")
                        .to_string(),
                    ext: path
                        .extension()
                        .and_then(|e| e.to_str())
                        .map(|s| s.to_ascii_lowercase())
                        .unwrap_or_default(),
                    kind,
                    size: meta.as_ref().map(|m| m.len()).unwrap_or(0),
                    modified: meta.and_then(|m| m.modified().ok()),
                    path: path.clone(),
                };
                self.all_items = vec![item];
                self.filtered_indices = vec![0];
            } else if let Some(found) = self
                .filtered_indices
                .iter()
                .position(|&raw| paths_equal(&self.all_items[raw].path, &path))
            {
                self.select_index(found, ctx, false);
                return;
            }

            self.selected_idx = Some(0);
            self.active_path = Some(path.clone());
            self.jump_input = String::from("1");
            self.filmstrip_scroll_to_selected = true;
            self.viewport.reset_all();
            self.pending_apply_open_zoom = true;
            self.anim_started = Instant::now();
            self.exif_cache = None;
            self.fallback_tex = None;
            self.stop_video();

            match kind {
                MediaKind::Image => {
                    self.pending_gl_release_video = true;
                    self.filter_mode = match self.settings.image_filter {
                        ImageFilterPref::SharpLanczos => FilterMode::SharpLanczos,
                        ImageFilterPref::PixelNearest => FilterMode::PixelNearest,
                    };
                    let waiting_early = self
                        .early_img_rx
                        .as_ref()
                        .is_some_and(|(p, _)| paths_equal(p, &path));
                    if !waiting_early && self.image_loader.get(&path).is_none() {
                        self.image_loader.request(&path, &[]);
                    }
                }
                MediaKind::Video => {
                    self.pending_gl_release_image = true;
                    let mixer = self.ensure_audio_sink();
                    let mut vp = match early_probe {
                        Some((ep, prx)) if paths_equal(&ep, &path) => {
                            VideoPlayer::new_with_probe(&path, prx, mixer, true)
                        }
                        _ => VideoPlayer::new(&path, mixer, true),
                    };
                    vp.volume = self.video_volume;
                    vp.muted = self.video_muted;
                    vp.looping = self.video_loop && !self.slideshow;
                    vp.speed = self.video_speed;
                    self.video_player = Some(vp);
                }
            }
            self.update_title(ctx);
            ctx.request_repaint();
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
            self.active_path = None;
            self.fallback_tex = None;
            self.pending_gl_release_image = true;
            self.pending_gl_release_video = true;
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
                        .or_else(|| self.active_path.clone())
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
            self.active_path = None;
            self.fallback_tex = None;
            self.pending_gl_release_image = true;
            self.pending_gl_release_video = true;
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
            self.active_path = None;
            self.fallback_tex = None;
            self.pending_gl_release_image = true;
            self.pending_gl_release_video = true;
            self.stop_video();
            self.update_title(ctx);
            return;
        }
        let idx = idx.min(self.filtered_indices.len() - 1);
        let new_path = self.all_items[self.filtered_indices[idx]].path.clone();
        let kind = self.all_items[self.filtered_indices[idx]].kind;
        let same_file = !force_reload
            && self
                .active_path
                .as_deref()
                .map(|cur| paths_equal(cur, &new_path))
                .unwrap_or(false);

        self.selected_idx = Some(idx);
        self.jump_input = (idx + 1).to_string();
        self.filmstrip_scroll_to_selected = true;
        self.slideshow_tick = Instant::now();

        if same_file {
            if kind == MediaKind::Image
                && self.filtered_indices.len() > 1
                && self.image_loader.get(&new_path).is_some()
            {
                let neighbors = self.neighbor_image_paths(idx);
                if !neighbors.is_empty() {
                    self.image_loader.request(&new_path, &neighbors);
                }
            }
            self.update_title(ctx);
            return;
        }

        self.active_path = Some(new_path.clone());
        self.viewport.reset_all();
        self.pending_apply_open_zoom = true;
        self.anim_started = Instant::now();
        self.exif_cache = None;
        self.fallback_tex = None;
        self.stop_video();

        match kind {
            MediaKind::Image => {
                self.pending_gl_release_video = true;
                self.filter_mode = match self.settings.image_filter {
                    ImageFilterPref::SharpLanczos => FilterMode::SharpLanczos,
                    ImageFilterPref::PixelNearest => FilterMode::PixelNearest,
                };
                let neighbors = self.neighbor_image_paths(idx);
                self.image_loader.request(&new_path, &neighbors);
            }
            MediaKind::Video => {
                self.pending_gl_release_image = true;
                let mixer = self.ensure_audio_sink();
                let mut vp = VideoPlayer::new(&new_path, mixer, true);
                vp.volume = self.video_volume;
                vp.muted = self.video_muted;
                vp.looping = self.video_loop && !self.slideshow;
                vp.speed = self.video_speed;
                self.video_player = Some(vp);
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
        let offsets: [isize; 2] = [1, -1];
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
            self.active_path = None;
            self.fallback_tex = None;
            self.pending_gl_release_image = true;
            self.pending_gl_release_video = true;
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

    fn save_current_png(&mut self, ctx: &egui::Context) {
        let Some(item) = self.current_item().cloned() else {
            return;
        };

        enum ExportSource {
            Ready(Arc<RgbaImage>),
            DecodeOnDisk {
                path: PathBuf,
                frame_idx: usize,
                max_side: u32,
            },
        }

        let (src, suffix) = if let Some(vp) = &self.video_player {
            let Some(frame) = vp.current_frame() else {
                return;
            };
            let Some(rgba) = video_frame_to_rgba(frame) else {
                return;
            };
            (ExportSource::Ready(Arc::new(rgba)), "_frame")
        } else if let Some(loaded) = self.image_loader.get(&item.path) {
            let (f_idx, _) = loaded.frame_at(self.anim_started.elapsed());
            if let Some(rgba) = loaded.frame_rgba(f_idx) {
                (ExportSource::Ready(rgba), "_export")
            } else {
                let max_side = self
                    .gl_renderer
                    .as_ref()
                    .map(|r| r.lock().unwrap_or_else(|e| e.into_inner()).max_texture_side())
                    .unwrap_or(DEFAULT_MAX_IMAGE_SIDE);
                (
                    ExportSource::DecodeOnDisk {
                        path: item.path.clone(),
                        frame_idx: f_idx,
                        max_side,
                    },
                    "_export",
                )
            }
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
            let tx = self.save_png_tx.clone();
            let c = ctx.clone();
            let _ = std::thread::Builder::new()
                .name("fuw-save-png".into())
                .spawn(move || {
                    let res = (|| -> Result<PathBuf, String> {
                        let img = match src {
                            ExportSource::Ready(arc) => arc,
                            ExportSource::DecodeOnDisk {
                                path,
                                frame_idx,
                                max_side,
                            } => {
                                let dec = decode_file(&path, max_side)?;
                                let frame = dec
                                    .frames
                                    .into_iter()
                                    .nth(frame_idx)
                                    .ok_or_else(|| "Frame unavailable".to_string())?;
                                Arc::new(frame.image)
                            }
                        };
                        img.save_with_format(&dest, image::ImageFormat::Png)
                            .map_err(|e| e.to_string())?;
                        Ok(dest)
                    })();
                    let _ = tx.send(res);
                    c.request_repaint();
                });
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
            if self.show_setup_modal {
                self.show_setup_modal = false;
                if !self.settings.default_app_prompt_dismissed {
                    self.settings.default_app_prompt_dismissed = true;
                    self.settings.save();
                }
                return;
            }
            if self.show_settings {
                self.show_settings = false;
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
            self.show_setup_modal = false;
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
            self.save_current_png(ctx);
            return;
        }
        if ctx.input(|i| i.key_pressed(Key::F12)) {
            self.show_perf_overlay = !self.show_perf_overlay;
            return;
        }

        if self.pending_delete.is_some()
            || self.show_settings
            || self.show_setup_modal
            || ctx.egui_wants_keyboard_input()
        {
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
            self.settings.show_filmstrip = self.show_filmstrip;
            self.settings.save();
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
                } else if arrow_right {
                    let delta = if shift { 1.0 } else { 5.0 };
                    if let Some(vp) = &mut self.video_player {
                        vp.skip(delta);
                    }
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
                if self.current_item().is_some_and(|i| i.is_image()) {
                    self.settings.image_filter = match self.filter_mode {
                        FilterMode::SharpLanczos => ImageFilterPref::SharpLanczos,
                        FilterMode::PixelNearest => ImageFilterPref::PixelNearest,
                    };
                    self.settings.save();
                }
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
        if act.toggle_theme {
            let next = match self.settings.theme_mode {
                ThemeMode::Dark => ThemeMode::Light,
                ThemeMode::Light => ThemeMode::Dark,
            };
            self.apply_theme_mode(ctx, next);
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
            }
        }
        if act.scrub_started {
            if let Some(vp) = &mut self.video_player {
                self.scrub_was_playing = vp.pause_for_scrub();
            }
        }
        if act.scrub_dragged_to.is_some() {
            self.scrub_live_preview = act.scrub_live_preview;
        }
        if let Some(target) = act.scrub_committed_to {
            if let Some(vp) = &mut self.video_player {
                vp.finish_scrub(target, self.scrub_was_playing);
            }
            self.scrub_was_playing = false;
            self.scrub_live_preview = None;
            self.scrub_preview.end_hover();
            self.preview_card_anim.reset();
        }
        if let Some(delta) = act.skip_delta {
            if let Some(vp) = &mut self.video_player {
                vp.skip(delta);
            }
        }
        if act.step_back {
            if let Some(vp) = &mut self.video_player {
                vp.step_backward();
            }
        }
        if act.step_fwd {
            if let Some(vp) = &mut self.video_player {
                vp.step_forward(ctx);
            }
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
            if self.settings.video_enhance_mode != VideoEnhanceMode::Off {
                self.filter_mode = FilterMode::SharpLanczos;
            }
            self.settings.save();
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
            if self.current_item().is_some_and(|i| i.is_image()) {
                self.settings.image_filter = match self.filter_mode {
                    FilterMode::SharpLanczos => ImageFilterPref::SharpLanczos,
                    FilterMode::PixelNearest => ImageFilterPref::PixelNearest,
                };
                self.settings.save();
            }
            let t = self.lang.t();
            self.toasts.push(
                format!("{}: {}", t.filter_prefix, self.filter_mode.description(self.lang)),
                ToastKind::Info,
            );
        }
        if act.save_frame_png {
            self.save_current_png(ctx);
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
                image: Option<Arc<RgbaImage>>,
                size: Vec2,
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
                    let frame_id = loaded.frame_ids[f_idx];
                    let gl_has_frame = self.gl_renderer.as_ref().is_some_and(|r| {
                        r.lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .uploaded_image_frame_id()
                            == Some(frame_id)
                    });
                    if !loaded.is_animated() && loaded.has_cpu_pixels() && gl_has_frame {
                        self.image_loader.release_cpu_pixels(&item.path);
                    }
                    let img_opt = loaded.frame_rgba(f_idx);
                    if img_opt.is_none() && (!gl_has_frame || self.gl_renderer.is_none()) {
                        self.image_loader.forget(&item.path);
                        self.image_loader.request(&item.path, &[]);
                        status_msg = Some((t.loading_image.into(), false));
                        ctx.request_repaint_after(Duration::from_millis(16));
                    } else {
                        let content = vec2(loaded.size[0] as f32, loaded.size[1] as f32);
                        active_media = Some(ActiveMedia::Image {
                            frame_id,
                            image: img_opt,
                            size: content,
                        });
                    }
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
            if self.pending_apply_open_zoom {
                self.pending_apply_open_zoom = false;
                if item.is_image() && self.settings.image_open_zoom == ImageOpenZoom::ActualSize {
                    self.viewport.set_physical_zoom(
                        1.0,
                        content,
                        canvas_rect.size(),
                        allow_upscale,
                        ppp,
                    );
                }
            }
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

            if item.is_video() && self.viewport.is_fit() {
                if canvas_resp.drag_started_by(PointerButton::Primary) {
                    if let Some(vp) = &mut self.video_player {
                        let start_t = vp.position();
                        self.scrub_was_playing = vp.pause_for_scrub();
                        self.canvas_scrub_active = true;
                        self.canvas_scrub_anchor_t = start_t;
                        self.scrub_pos = Some(start_t);
                        let canvas_long = (canvas_rect.width().min(960.0) * ppp)
                            .round()
                            .clamp(480.0, 960.0) as u32;
                        self.scrub_live_preview =
                            self.scrub_preview.request_fine_scrub(start_t, canvas_long);
                        self.last_activity = Instant::now();
                    }
                }
                if self.canvas_scrub_active && canvas_resp.dragged_by(PointerButton::Primary) {
                    let dur = self
                        .video_player
                        .as_ref()
                        .map(|v| v.duration())
                        .unwrap_or(0.0)
                        .max(0.01);
                    let dx = canvas_resp.drag_delta().x;
                    let cur_t = self.scrub_pos.unwrap_or(self.canvas_scrub_anchor_t);
                    let shift = ctx.input(|i| i.modifiers.shift);
                    let base = (dur / (canvas_rect.width().max(400.0) as f64 * 4.0))
                        .clamp(0.004, 0.040);
                    let speed_mul = if shift {
                        0.25
                    } else {
                        1.0 + ((dx.abs() - 4.0).max(0.0) as f64 / 14.0).min(3.0)
                    };
                    let new_t = (cur_t + dx as f64 * base * speed_mul).clamp(0.0, dur);
                    self.scrub_pos = Some(new_t);
                    self.last_activity = Instant::now();
                    ctx.set_cursor_icon(CursorIcon::ResizeHorizontal);
                    let canvas_long = (canvas_rect.width().min(960.0) * ppp)
                        .round()
                        .clamp(480.0, 960.0) as u32;
                    self.scrub_live_preview =
                        self.scrub_preview.request_fine_scrub(new_t, canvas_long);
                }
                let stopped = self.canvas_scrub_active
                    && (canvas_resp.drag_stopped_by(PointerButton::Primary)
                        || !ctx.input(|i| i.pointer.button_down(PointerButton::Primary)));
                if stopped {
                    let final_t = self.scrub_pos.unwrap_or(self.canvas_scrub_anchor_t);
                    if let Some(vp) = &mut self.video_player {
                        vp.finish_scrub(final_t, self.scrub_was_playing);
                    }
                    self.canvas_scrub_active = false;
                    self.scrub_was_playing = false;
                    self.scrub_pos = None;
                    self.scrub_live_preview = None;
                    self.scrub_preview.end_hover();
                } else if hud_alpha <= 0.05
                    && canvas_resp.hovered()
                    && !Popup::is_any_open(ctx)
                {
                    ctx.set_cursor_icon(CursorIcon::None);
                }
            } else if canvas_resp.dragged_by(PointerButton::Primary) {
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

            let video_enable_fsr = item.is_video()
                && self.filter_mode == FilterMode::SharpLanczos
                && self.settings.video_enhance_mode == VideoEnhanceMode::GpuRestore;
            let video_restore_strength = if video_enable_fsr {
                self.settings.video_restore_strength
            } else {
                0.0
            };

            let show_live_scrub = item.is_video()
                && self.scrub_live_preview.is_some()
                && (self.canvas_scrub_active
                    || (self.scrub_pos.is_some() && self.settings.scrub_live_canvas));

            if show_live_scrub {
                if let Some(pf) = &self.scrub_live_preview {
                    let painter = ui.painter_at(canvas_rect);
                    theme::paint_rotated_texture(&painter, pf.texture.id(), quad, Color32::WHITE);
                }
            } else if let Some(renderer) = &self.gl_renderer {
                let renderer = renderer.clone();
                let filter = self.filter_mode;
                let bg_linear = bg_canvas_linear();
                let rel_img = std::mem::take(&mut self.pending_gl_release_image);
                let rel_vid = std::mem::take(&mut self.pending_gl_release_video);
                let painter = ui.painter_at(canvas_rect);
                let cb = egui::PaintCallback {
                    rect: canvas_rect,
                    callback: Arc::new(eframe::egui_glow::CallbackFn::new(move |info, gl_painter| {
                        let mut r = renderer.lock().unwrap_or_else(|e| e.into_inner());
                        let gl = gl_painter.gl();
                        if rel_img {
                            r.release_image_slot(gl);
                        }
                        if rel_vid {
                            r.release_video_slot(gl);
                        }
                        match &media {
                            ActiveMedia::Image { frame_id, image, .. } => {
                                r.draw_image(
                                    gl,
                                    &info,
                                    quad,
                                    phys_scale,
                                    filter,
                                    bg_linear,
                                    *frame_id,
                                    image.as_deref(),
                                );
                            }
                            ActiveMedia::Video { frame, .. } => {
                                r.draw_video_frame(
                                    gl,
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
                    })),
                };
                painter.add(cb);
            } else if let ActiveMedia::Image {
                frame_id,
                image: Some(image),
                ..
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
            let p = theme::palette();
            let color = if is_err { p.danger } else { p.text_mid };
            ui.painter_at(canvas_rect).text(
                canvas_rect.center(),
                egui::Align2::CENTER_CENTER,
                msg,
                egui::FontId::proportional(15.0),
                color,
            );
        }

        // Sleek floating top-center ms HUD pill while directly dragging video frame
        if self.canvas_scrub_active {
            if let Some(cur_t) = self.scrub_pos {
                let p = theme::palette();
                let delta = cur_t - self.canvas_scrub_anchor_t;
                let sign = if delta >= 0.0 { "+" } else { "-" };
                let label = format!("{}  ({sign}{:.3}s)", format_time_ms(cur_t), delta.abs());
                egui::Area::new(Id::unique("canvas_scrub_ms_pill"))
                    .order(Order::Tooltip)
                    .interactable(false)
                    .anchor(
                        egui::Align2::CENTER_TOP,
                        vec2(
                            canvas_rect.center().x - ctx.viewport_rect().center().x,
                            canvas_rect.top() + 16.0 - ctx.viewport_rect().top(),
                        ),
                    )
                    .show(ctx, |ui| {
                        egui::Frame::new()
                            .fill(p.pill_dark)
                            .stroke(Stroke::new(1.0, p.hairline_strong))
                            .corner_radius(CornerRadius::same(16))
                            .shadow(theme::shadow_e2())
                            .inner_margin(egui::Margin::symmetric(14, 6))
                            .show(ui, |ui| {
                                ui.label(
                                    egui::RichText::new(label)
                                        .font(theme::font_mono(12.5))
                                        .color(p.pill_dark_text),
                                );
                            });
                    });
            }
        }

        // Sleek floating side arrows (only appear near left/right edge or on hover)
        if self.filtered_indices.len() > 1 && canvas_rect.width() > 360.0 {
            let p = theme::palette();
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
                    let near = p_pos.is_some_and(|pt| r.expand(56.0).contains(pt));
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
                                    p.surface_3
                                } else {
                                    p.glass_fill
                                };
                                ui.painter().rect(
                                    ar,
                                    CornerRadius::same(12),
                                    bg,
                                    Stroke::new(1.0, p.hairline_strong),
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
                                    p.text_hi,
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

        // Video HUD / Image Toolbar / Perf Overlay
        if item.is_video() {
            let mut hud_act = HudActions::default();
            if self.video_player.as_ref().is_some_and(|vp| vp.error.is_none() || vp.is_ready()) {
                let sb_stats = self.scrub_preview.stats();
                let sb_frac = self.scrub_preview.storyboard_fraction();
                if let Some(vp) = self.video_player.as_ref() {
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
                        scrub_stats: &sb_stats,
                        scrub_preview: &mut self.scrub_preview,
                        preview_card_anim: &mut self.preview_card_anim,
                        scrub_pos: &mut self.scrub_pos,
                        show_remaining: &mut self.hud_show_remaining,
                        speed: vp.speed,
                        muted: self.video_muted,
                        volume: self.video_volume,
                        looping: self.video_loop,
                        fullscreen: self.fullscreen,
                        settings: &mut self.settings,
                        filter_mode: &mut self.filter_mode,
                    };
                    hud_act = hud::render_video_hud(ctx, &mut hs);
                }
                if hud_act.interact_active {
                    *hud_interact_out = true;
                }
                self.apply_hud_actions(hud_act, ctx);
            }
        } else {
            // Centered minimal draggable floating glass toolbar for images
            let is_one_to_one = !self.viewport.is_fit() && (image_phys_scale - 1.0).abs() < 0.02;
            let img_act = hud::render_image_toolbar(
                ctx,
                canvas_rect,
                hud_alpha,
                &t,
                self.lang,
                self.viewport.mode,
                image_phys_scale,
                self.fullscreen,
                is_one_to_one,
                &mut self.filter_mode,
                &mut self.settings,
            );
            if img_act.interact_active {
                *hud_interact_out = true;
            }
            self.apply_hud_actions(img_act, ctx);
        }

        if self.show_perf_overlay {
            let ql = self.video_player.as_ref().map(|v| v.queue_len()).unwrap_or(0);
            let lf = self
                .video_player
                .as_ref()
                .map(|v| v.late_frames())
                .unwrap_or(0);
            hud::render_perf_overlay(ctx, canvas_rect, &self.scrub_preview.stats(), ql, lf);
        }
    }

    fn apply_settings_actions(&mut self, act: SettingsActions, ctx: &egui::Context) {
        if act.theme_changed {
            self.apply_theme_mode(ctx, self.settings.theme_mode);
        }
        if act.reset_hud_positions {
            self.settings.video_hud_pos = None;
            self.settings.image_hud_pos = None;
            self.settings.save();
            self.toasts
                .push(self.lang.t().bars_reset_toast, ToastKind::Info);
        }
        if act.open_default_setup {
            self.show_settings = false;
            self.setup_modal_state = SetupModalState::Prompt;
            self.show_setup_modal = true;
        }
        if act.settings_changed {
            self.show_filmstrip = self.settings.show_filmstrip;
            self.slideshow_secs = self.settings.slideshow_secs;
            if self.current_item().is_some_and(|i| i.is_video()) {
                if self.settings.video_enhance_mode != VideoEnhanceMode::Off {
                    self.filter_mode = FilterMode::SharpLanczos;
                }
            } else {
                self.filter_mode = match self.settings.image_filter {
                    ImageFilterPref::SharpLanczos => FilterMode::SharpLanczos,
                    ImageFilterPref::PixelNearest => FilterMode::PixelNearest,
                };
            }
            if !act.theme_changed {
                self.settings.save();
            }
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
        if let Some(l) = act.set_language {
            self.set_language(l);
        }
    }
}

impl eframe::App for FuwApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();

        if let Some((epath, rx)) = self.early_img_rx.take() {
            match rx.try_recv() {
                Ok(res) => {
                    self.image_loader.inject_decoded(epath, res);
                    ctx.request_repaint();
                }
                Err(crossbeam_channel::TryRecvError::Empty) => {
                    self.early_img_rx = Some((epath, rx));
                }
                Err(crossbeam_channel::TryRecvError::Disconnected) => {}
            }
        }
        if let Some(rx) = self.early_audio_rx.take() {
            match rx.try_recv() {
                Ok(sink) => {
                    self.audio_sink = sink;
                    if let (Some(s), Some(vp)) = (&self.audio_sink, &mut self.video_player) {
                        if !vp.has_audio_output() {
                            vp.attach_mixer(s.mixer().clone());
                        }
                    }
                }
                Err(crossbeam_channel::TryRecvError::Empty) => {
                    self.early_audio_rx = Some(rx);
                }
                Err(crossbeam_channel::TryRecvError::Disconnected) => {}
            }
        }

        self.poll_scan(&ctx);
        let protect = self
            .current_item()
            .map(|i| i.path.clone())
            .unwrap_or_default();
        self.image_loader.poll(&protect);

        while let Ok(res) = self.save_png_rx.try_recv() {
            let t = self.lang.t();
            match res {
                Ok(p) => {
                    let name = p
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("frame.png");
                    self.toasts
                        .push(format!("{}: {name}", t.saved_png_prefix), ToastKind::Success);
                }
                Err(e) => self
                    .toasts
                    .push(format!("{}: {e}", t.save_failed_prefix), ToastKind::Error),
            }
        }

        self.thumbnails.begin_frame();
        if self.view_mode == ViewMode::Viewer && (!self.show_filmstrip || self.fullscreen) {
            self.thumbnails.trim_to(0);
        }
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
            let prev_strip = self.show_filmstrip;
            let prev_slide_secs = self.slideshow_secs;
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
            if self.show_filmstrip != prev_strip || self.slideshow_secs != prev_slide_secs {
                self.settings.show_filmstrip = self.show_filmstrip;
                self.settings.slideshow_secs = self.slideshow_secs;
                self.settings.save();
            }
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
            let prev_strip = self.show_filmstrip;
            let prev_slide_secs = self.slideshow_secs;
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
            if self.show_filmstrip != prev_strip || self.slideshow_secs != prev_slide_secs {
                self.settings.show_filmstrip = self.show_filmstrip;
                self.settings.slideshow_secs = self.slideshow_secs;
                self.settings.save();
            }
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
        );
        self.apply_settings_actions(s_act, &ctx);

        // First-Run Default Media Viewer Setup Modal
        if self.show_setup_modal {
            let su = setup_modal::render_setup_modal(
                &ctx,
                &mut self.show_setup_modal,
                &self.setup_modal_state,
                &t,
            );
            match su.action {
                SetupModalAction::None => {}
                SetupModalAction::InstallAndRegister => {
                    match win_install::install_and_register_windows(true) {
                        Ok(rep) => {
                            self.settings.default_app_prompt_dismissed = true;
                            self.settings.save();
                            self.setup_modal_state = SetupModalState::Done {
                                formats: rep.formats_registered,
                                auto_defaults: rep.auto_default_count,
                            };
                            self.toasts.push(t.setup_toast_ok, ToastKind::Info);
                        }
                        Err(err) => {
                            self.setup_modal_state = SetupModalState::Error(err);
                        }
                    }
                }
                SetupModalAction::Dismiss | SetupModalAction::CloseDone => {
                    self.show_setup_modal = false;
                    if !self.settings.default_app_prompt_dismissed {
                        self.settings.default_app_prompt_dismissed = true;
                        self.settings.save();
                    }
                }
            }
        }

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
            let p = theme::palette();
            let screen = ctx.viewport_rect();
            egui::Area::new(Id::unique("studio_drop_overlay"))
                .order(Order::Foreground)
                .fixed_pos(screen.min)
                .show(&ctx, |ui| {
                    let painter = ui.painter();
                    painter.rect_filled(screen, CornerRadius::ZERO, p.backdrop);
                    painter.rect_stroke(
                        screen.shrink(16.0),
                        CornerRadius::same(16),
                        Stroke::new(2.0, p.accent),
                        StrokeKind::Inside,
                    );
                    painter.text(
                        screen.center(),
                        egui::Align2::CENTER_CENTER,
                        t.drop_overlay_msg,
                        theme::font_semibold(22.0),
                        p.text_hi,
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
    let c = theme::palette().canvas;
    [
        srgb_u8_to_linear(c.r()),
        srgb_u8_to_linear(c.g()),
        srgb_u8_to_linear(c.b()),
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

fn video_frame_to_rgba(frame: &VideoFrame) -> Option<RgbaImage> {
    let w = frame.width;
    let h = frame.height;
    if w == 0 || h == 0 {
        return None;
    }
    let npix = (w as usize).checked_mul(h as usize)?;
    if frame.format == FrameFormat::Rgba {
        let need = npix.checked_mul(4)?;
        if frame.data.len() < need {
            return None;
        }
        return RgbaImage::from_raw(w, h, frame.data[..need].to_vec());
    }

    let cw = match frame.format {
        FrameFormat::Yuv420p => w.div_ceil(2),
        FrameFormat::Yuv444p => w,
        FrameFormat::Rgba => unreachable!(),
    };
    let ch = match frame.format {
        FrameFormat::Yuv420p => h.div_ceil(2),
        FrameFormat::Yuv444p => h,
        FrameFormat::Rgba => unreachable!(),
    };
    let csize = (cw as usize).checked_mul(ch as usize)?;
    if frame.data.len() < npix + 2 * csize {
        return None;
    }

    let y_plane = &frame.data[..npix];
    let u_plane = &frame.data[npix..npix + csize];
    let v_plane = &frame.data[npix + csize..npix + 2 * csize];

    let (y_off, y_scale, c_scale, kr, kb) = match (frame.matrix, frame.range) {
        (ColorMatrix::Bt601, ColorRange::Limited) => (16.0_f32, 255.0 / 219.0, 255.0 / 224.0, 0.299, 0.114),
        (ColorMatrix::Bt601, ColorRange::Full) => (0.0, 1.0, 1.0, 0.299, 0.114),
        (ColorMatrix::Bt709, ColorRange::Limited) => (16.0, 255.0 / 219.0, 255.0 / 224.0, 0.2126, 0.0722),
        (ColorMatrix::Bt709, ColorRange::Full) => (0.0, 1.0, 1.0, 0.2126, 0.0722),
        (ColorMatrix::Bt2020, ColorRange::Limited) => (16.0, 255.0 / 219.0, 255.0 / 224.0, 0.2627, 0.0593),
        (ColorMatrix::Bt2020, ColorRange::Full) => (0.0, 1.0, 1.0, 0.2627, 0.0593),
    };
    let kg = 1.0 - kr - kb;
    let r_v = 2.0 * (1.0 - kr) * c_scale;
    let g_u = -2.0 * kb * (1.0 - kb) / kg * c_scale;
    let g_v = -2.0 * kr * (1.0 - kr) / kg * c_scale;
    let b_u = 2.0 * (1.0 - kb) * c_scale;

    let mut out = vec![255u8; npix * 4];
    for py in 0..h as usize {
        let cy = if frame.format == FrameFormat::Yuv420p { py / 2 } else { py };
        let row_y = py * w as usize;
        let row_c = cy * cw as usize;
        for px in 0..w as usize {
            let cx = if frame.format == FrameFormat::Yuv420p { px / 2 } else { px };
            let y = (y_plane[row_y + px] as f32 - y_off) * y_scale;
            let u = u_plane[row_c + cx] as f32 - 128.0;
            let v = v_plane[row_c + cx] as f32 - 128.0;
            let o = (row_y + px) * 4;
            out[o] = (y + r_v * v).clamp(0.0, 255.0) as u8;
            out[o + 1] = (y + g_u * u + g_v * v).clamp(0.0, 255.0) as u8;
            out[o + 2] = (y + b_u * u).clamp(0.0, 255.0) as u8;
        }
    }
    RgbaImage::from_raw(w, h, out)
}
