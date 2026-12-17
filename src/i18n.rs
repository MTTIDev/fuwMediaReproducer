//! Localization support: English (default) and Spanish, with local-only preference persistence.

use std::path::PathBuf;

use crate::settings::StoryboardDensity;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Language {
    #[default]
    En,
    Es,
}

impl Language {
    pub const ALL: [Language; 2] = [Language::En, Language::Es];

    pub fn code(self) -> &'static str {
        match self {
            Language::En => "EN",
            Language::Es => "ES",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Language::En => "English",
            Language::Es => "Español",
        }
    }

    pub fn toggle(self) -> Self {
        match self {
            Language::En => Language::Es,
            Language::Es => Language::En,
        }
    }

    pub fn t(self) -> Texts {
        match self {
            Language::En => EN_TEXTS,
            Language::Es => ES_TEXTS,
        }
    }
}

fn pref_path() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA")
        .or_else(|| std::env::var_os("XDG_CONFIG_HOME"))
        .or_else(|| std::env::var_os("HOME"))
        .map(|base| PathBuf::from(base).join("fuwMediaReproducer").join("lang.txt"))
}

/// Loads saved language preference from local disk, defaulting to English.
pub fn load_saved() -> Language {
    let Some(path) = pref_path() else {
        return Language::En;
    };
    match std::fs::read_to_string(path) {
        Ok(s) if s.trim().eq_ignore_ascii_case("es") => Language::Es,
        _ => Language::En,
    }
}

/// Persists language preference locally (never touches network).
pub fn save(lang: Language) {
    let Some(path) = pref_path() else {
        return;
    };
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let val = match lang {
        Language::En => "en",
        Language::Es => "es",
    };
    let _ = std::fs::write(path, val);
}

#[derive(Clone, Copy)]
pub struct Texts {
    pub app_name: &'static str,

    // Top bar & Menus
    pub open_folder_btn: &'static str,
    pub open_folder_tip: &'static str,
    pub open_file_btn: &'static str,
    pub open_file_tip: &'static str,
    pub file_dialog_filter: &'static str,
    pub subfolders_chk: &'static str,
    pub subfolders_tip: &'static str,
    pub viewer_btn: &'static str,
    pub viewer_tip: &'static str,
    pub gallery_btn: &'static str,
    pub gallery_tip: &'static str,
    pub search_hint: &'static str,
    pub clear_search_tip: &'static str,
    pub filter_tip: &'static str,
    pub sort_label: &'static str,
    pub sort_asc: &'static str,
    pub sort_desc: &'static str,
    pub slideshow_label: &'static str,
    pub slideshow_interval_label: &'static str,
    pub strip_tip: &'static str,
    pub info_tip: &'static str,
    pub trash_btn: &'static str,
    pub trash_tip: &'static str,
    pub fullscreen_tip: &'static str,
    pub settings_btn: &'static str,
    pub settings_tip: &'static str,
    pub more_tip: &'static str,
    pub help_btn: &'static str,

    // Image toolbar
    pub rot_ccw_tip: &'static str,
    pub rot_cw_tip: &'static str,
    pub zoom_out_tip: &'static str,
    pub fit_btn: &'static str,
    pub fit_tip: &'static str,
    pub zoom_in_tip: &'static str,
    pub actual_size_tip: &'static str,

    // Toast & error feedback
    pub path_not_found: &'static str,
    pub path_copied: &'static str,
    pub filter_prefix: &'static str,
    pub trash_failed_prefix: &'static str,
    pub moved_to_trash_prefix: &'static str,
    pub saved_png_prefix: &'static str,
    pub save_failed_prefix: &'static str,

    // Viewer & video controls
    pub image_open_err_prefix: &'static str,
    pub loading_image: &'static str,
    pub video_play_err_prefix: &'static str,
    pub opening_video: &'static str,
    pub prev_tip: &'static str,
    pub next_tip: &'static str,
    pub play_pause_tip: &'static str,
    pub seek_back_tip: &'static str,
    pub seek_fwd_tip: &'static str,
    pub prev_frame_tip: &'static str,
    pub next_frame_tip: &'static str,
    pub speed_tip: &'static str,
    pub loop_tip: &'static str,
    pub mute_tip: &'static str,
    pub video_enhance_tip: &'static str,
    pub save_frame_png: &'static str,
    pub unindexed_badge: &'static str,
    pub hdr_fallback_badge: &'static str,
    pub discard_btn: &'static str,
    pub cancel_btn: &'static str,

    // Empty state & drop overlay
    pub scanning_folder: &'static str,
    pub no_filter_matches: &'static str,
    pub clear_filters_btn: &'static str,
    pub no_media_found_prefix: &'static str,
    pub open_another_folder_btn: &'static str,
    pub empty_headline: &'static str,
    pub tagline: &'static str,
    pub open_folder_ellipsis: &'static str,
    pub open_file_ellipsis: &'static str,
    pub drop_hint: &'static str,
    pub drop_overlay_msg: &'static str,

    // Gallery
    pub gallery_heading: &'static str,
    pub items_suffix: &'static str,
    pub size_label: &'static str,
    pub back_to_viewer_btn: &'static str,

    // Info drawer
    pub details_heading: &'static str,
    pub no_file_selected: &'static str,
    pub info_position: &'static str,
    pub info_of: &'static str,
    pub info_type: &'static str,
    pub kind_video: &'static str,
    pub kind_image: &'static str,
    pub info_size: &'static str,
    pub info_modified: &'static str,
    pub info_resolution: &'static str,
    pub info_icc_color: &'static str,
    pub icc_converted: &'static str,
    pub icc_direct_srgb: &'static str,
    pub info_gpu_scaling: &'static str,
    pub info_native_gl: &'static str,
    pub info_animation: &'static str,
    pub frames_word: &'static str,
    pub info_video_output: &'static str,
    pub info_duration: &'static str,
    pub info_video_codec: &'static str,
    pub info_pixel_pipeline: &'static str,
    pub info_audio: &'static str,
    pub no_audio_track: &'static str,
    pub exif_heading: &'static str,
    pub copy_path_btn: &'static str,
    pub open_explorer_btn: &'static str,

    // Modals & settings
    pub delete_modal_title: &'static str,
    pub delete_confirm_prefix: &'static str,
    pub delete_confirm_suffix: &'static str,
    pub skip_confirm_chk: &'static str,
    pub settings_modal_title: &'static str,
    pub settings_tabs: [&'static str; 5],
    pub settings_tab_subtitles: [&'static str; 5],
    pub settings_appearance_heading: &'static str,
    pub theme_label: &'static str,
    pub theme_desc: &'static str,
    pub theme_dark: &'static str,
    pub theme_light: &'static str,
    pub theme_toggle_tip: &'static str,
    pub language_desc: &'static str,
    pub skip_delete_desc: &'static str,
    pub hud_drag_tip: &'static str,
    pub reset_bars_label: &'static str,
    pub reset_bars_desc: &'static str,
    pub reset_bars_btn: &'static str,
    pub bars_reset_toast: &'static str,
    pub canvas_scrub_heading: &'static str,
    pub canvas_scrub_desc: &'static str,
    pub privacy_badges: [&'static str; 4],
    pub option_off_label: &'static str,
    pub settings_video_heading: &'static str,
    pub option_video_off_desc: &'static str,
    pub video_gpu_label: &'static str,
    pub video_gpu_desc: &'static str,
    pub video_restore_strength_label: &'static str,
    pub enhance_off_btn: &'static str,
    pub enhance_gpu_btn: &'static str,

    pub settings_scrub_heading: &'static str,
    pub scrub_density_label: &'static str,
    pub scrub_densities: [&'static str; 3],
    pub scrub_density_desc: &'static str,
    pub scrub_disk_cache_label: &'static str,
    pub scrub_disk_cache_desc: &'static str,
    pub scrub_live_canvas_label: &'static str,
    pub scrub_live_canvas_desc: &'static str,
    pub skip_delete_setting_label: &'static str,

    pub settings_language_heading: &'static str,
    pub settings_privacy_heading: &'static str,
    pub settings_privacy_note: &'static str,
    pub info_upscale_off: &'static str,
    pub video_badge_gpu: &'static str,
    pub help_modal_title: &'static str,
    pub shortcuts: [(&'static str, &'static str); 21],
}

impl Texts {
    pub fn scrub_density_name(&self, d: StoryboardDensity) -> &'static str {
        match d {
            StoryboardDensity::Compact => self.scrub_densities[0],
            StoryboardDensity::Standard => self.scrub_densities[1],
            StoryboardDensity::Dense => self.scrub_densities[2],
        }
    }
}

pub const EN_TEXTS: Texts = Texts {
    app_name: "fuwMediaReproducer",

    open_folder_btn: "Open folder",
    open_folder_tip: "Open folder (Ctrl+O)",
    open_file_btn: "Open file",
    open_file_tip: "Open image or video (Ctrl+Shift+O)",
    file_dialog_filter: "Images and videos",
    subfolders_chk: "Include subfolders",
    subfolders_tip: "Scan nested directories recursively",
    viewer_btn: "Viewer",
    viewer_tip: "Viewer canvas (G)",
    gallery_btn: "Gallery",
    gallery_tip: "Media grid (G)",
    search_hint: "Search filename…",
    clear_search_tip: "Clear search",
    filter_tip: "Filter, sort & slideshow",
    sort_label: "Sort",
    sort_asc: "Ascending",
    sort_desc: "Descending",
    slideshow_label: "Slideshow",
    slideshow_interval_label: "Interval",
    strip_tip: "Thumbnail strip (T)",
    info_tip: "Details & EXIF (I)",
    trash_btn: "Move to Recycle Bin",
    trash_tip: "Move to Recycle Bin (Del)",
    fullscreen_tip: "Toggle fullscreen (F / F11)",
    settings_btn: "Settings",
    settings_tip: "Settings (Ctrl+,)",
    more_tip: "More actions",
    help_btn: "Keyboard shortcuts",

    rot_ccw_tip: "Rotate 90° left (Shift+R)",
    rot_cw_tip: "Rotate 90° right (R)",
    zoom_out_tip: "Zoom out (-)",
    fit_btn: "Fit",
    fit_tip: "Fit to window (0)",
    zoom_in_tip: "Zoom in (+)",
    actual_size_tip: "Exact 1:1 physical pixels (1)",

    path_not_found: "Path not found",
    path_copied: "Path copied to clipboard",
    filter_prefix: "Filter",
    trash_failed_prefix: "Could not move to Recycle Bin",
    moved_to_trash_prefix: "Moved to Recycle Bin",
    saved_png_prefix: "Saved PNG",
    save_failed_prefix: "Save failed",

    image_open_err_prefix: "Could not open image:",
    loading_image: "Loading image…",
    video_play_err_prefix: "Could not play video:",
    opening_video: "Opening video…",
    prev_tip: "Previous file",
    next_tip: "Next file",
    play_pause_tip: "Play / Pause (Space)",
    seek_back_tip: "Back 5 s (←)",
    seek_fwd_tip: "Forward 5 s (→)",
    prev_frame_tip: "Previous frame (,)",
    next_frame_tip: "Next frame (.)",
    speed_tip: "Playback speed",
    loop_tip: "Loop video (L)",
    mute_tip: "Mute / Unmute (M)",
    video_enhance_tip: "Real-time GPU video restoration",
    save_frame_png: "Save current frame (Ctrl+S)",
    unindexed_badge: "Indexing…",
    hdr_fallback_badge: "HDR",
    discard_btn: "Close (Esc)",
    cancel_btn: "Cancel",

    scanning_folder: "Scanning folder…",
    no_filter_matches: "No files match the active filter or search.",
    clear_filters_btn: "Clear filters",
    no_media_found_prefix: "No images or videos found in:",
    open_another_folder_btn: "Open another folder",
    empty_headline: "Drop photos & videos here",
    tagline: "Lightweight 100% offline OpenGL 3.3 studio viewer & millisecond video scrubber",
    open_folder_ellipsis: "Open folder…",
    open_file_ellipsis: "Open file…",
    drop_hint: "Supports 36 image & video formats",
    drop_overlay_msg: "Drop folder or media file to open",

    gallery_heading: "Gallery",
    items_suffix: "items",
    size_label: "Tile size",
    back_to_viewer_btn: "Viewer",

    details_heading: "Details",
    no_file_selected: "No file selected",
    info_position: "Index",
    info_of: "of",
    info_type: "Type",
    kind_video: "Video",
    kind_image: "Image",
    info_size: "Size",
    info_modified: "Modified",
    info_resolution: "Resolution",
    info_icc_color: "ICC Color",
    icc_converted: "Converted to sRGB",
    icc_direct_srgb: "Direct sRGB",
    info_gpu_scaling: "Pipeline",
    info_native_gl: "OpenGL 3.3 (1:1 / Lanczos-3)",
    info_animation: "Animation",
    frames_word: "frames",
    info_video_output: "Decoded size",
    info_duration: "Duration",
    info_video_codec: "Video codec",
    info_pixel_pipeline: "Pixel format",
    info_audio: "Audio",
    no_audio_track: "No audio",
    exif_heading: "EXIF metadata",
    copy_path_btn: "Copy path",
    open_explorer_btn: "Show in Explorer",

    delete_modal_title: "Move to Recycle Bin",
    delete_confirm_prefix: "Move \"",
    delete_confirm_suffix: "\" to the Recycle Bin?",
    skip_confirm_chk: "Don't ask again",
    settings_modal_title: "Settings",
    settings_tabs: [
        "General",
        "Playback & Scrub",
        "Video Enhance",
        "Shortcuts",
        "Privacy & About",
    ],
    settings_tab_subtitles: [
        "Customize studio appearance, language, and floating toolbar layout.",
        "Tune Media Foundation millisecond frame previews and disk behavior.",
        "Configure real-time OpenGL 3.3 GPU restoration shaders for playback.",
        "Quick keyboard and mouse navigation across images and videos.",
        "100% local offline design with zero telemetry or network crates.",
    ],
    settings_appearance_heading: "Studio Theme",
    theme_label: "Appearance",
    theme_desc: "Switch between obsidian studio Dark and daylight studio Light mode.",
    theme_dark: "Studio Dark",
    theme_light: "Studio Light",
    theme_toggle_tip: "Toggle Dark / Light theme",
    language_desc: "Changes labels across top bar, inspector, and settings.",
    skip_delete_desc: "Send files directly to the Recycle Bin without a confirmation dialog.",
    hud_drag_tip: "Drag to reposition (Double-click to reset)",
    reset_bars_label: "Floating HUD & toolbar positions",
    reset_bars_desc: "Restore video controls and image zoom bar to default corners.",
    reset_bars_btn: "Reset layout",
    bars_reset_toast: "Floating bar positions reset",
    canvas_scrub_heading: "Direct Canvas Fine Scrubbing",
    canvas_scrub_desc: "Click, hold, and gently drag anywhere on a video frame to scrub millisecond-by-millisecond in real time (hold Shift for ultra-slow precision).",
    privacy_badges: [
        "Zero networking libraries compiled (verify in Cargo.toml)",
        "Zero telemetry, crash uploads, or background phoning home",
        "In-process Media Foundation scrubbing runs strictly in RAM",
        "Clean OS Windows Job Object child-process lifecycle",
    ],
    option_off_label: "Off",
    settings_video_heading: "Real-Time GPU Video Restoration",
    option_video_off_desc: "Exact GPU YUV→sRGB + Catmull-Rom chroma without extra restoration filters.",
    video_gpu_label: "GPU Restore",
    video_gpu_desc: "Real-time 60+ FPS debanding, edge-preserving deblocking, and FSR 1.0 sharpening on GPU.",
    video_restore_strength_label: "Restoration strength",
    enhance_off_btn: "Off",
    enhance_gpu_btn: "GPU",

    settings_scrub_heading: "Millisecond Video Scrubbing",
    scrub_density_label: "Storyboard density",
    scrub_densities: ["Compact", "Standard", "Dense"],
    scrub_density_desc: "In-process Media Foundation keyframes pre-warmed for instant 0 ms hover previews (FFmpeg fallback for HDR).",
    scrub_disk_cache_label: "Persist scrub storyboard to local QOI cache",
    scrub_disk_cache_desc: "Off by default for maximum privacy and zero disk footprint.",
    scrub_live_canvas_label: "Show preview on canvas while dragging seek bar",
    scrub_live_canvas_desc: "Updates the main viewport immediately while scrubbing before committing the seek.",
    skip_delete_setting_label: "Skip Recycle Bin confirmation",

    settings_language_heading: "Interface language",
    settings_privacy_heading: "100% Local, Offline & Lightweight",
    settings_privacy_note: "Zero telemetry, zero analytics, zero network libraries, zero AI models or downloads. All decoding, OpenGL 3.3 GPU video restoration, and Windows Media Foundation millisecond scrubbing execute strictly locally in RAM.",
    info_upscale_off: "Exact GPU (Off)",
    video_badge_gpu: "GPU Restore",
    help_modal_title: "Keyboard Shortcuts",
    shortcuts: [
        ("Ctrl + O  /  Ctrl + Shift + O", "Open folder / Open file"),
        ("Ctrl + F  /  Ctrl + G", "Search filename / Jump to #index"),
        ("Ctrl + ,  /  ?", "Open Settings / Keyboard shortcuts"),
        ("F  or  F11  /  Esc", "Toggle fullscreen / Close overlay"),
        ("G  /  T  /  I", "Viewer↔Gallery / Filmstrip / Details"),
        ("S  /  Delete", "Slideshow / Move to Recycle Bin"),
        ("A / D  or  PgUp / PgDn", "Previous / next file (works in video too)"),
        ("← / → (Images)", "Previous / next image"),
        ("Home / End", "First / last file"),
        ("Mouse Wheel / Drag", "Zoom at cursor / Pan"),
        ("Hold & Drag on video", "Fine ms-precision video scrub (Shift: slow)"),
        ("+ / -  /  0  /  1", "Zoom / Fit window / Exact 1:1 pixels"),
        ("R  /  Shift + R  /  N", "Rotate 90° / Toggle Lanczos vs Pixel"),
        ("Space", "Play or pause video (or next image)"),
        ("← / → (Video)", "Seek ∓5 s (Shift+←/→ for ∓1 s)"),
        (",  /  .", "Previous / next frame (while paused)"),
        ("↑ / ↓  /  M  /  L", "Volume ±5% / Mute / Loop"),
        ("Ctrl + S", "Save current frame / image as PNG"),
        ("H", "Open Shortcuts reference"),
        ("F12", "Toggle live scrub, FPS & RAM diagnostics"),
        ("Double-click canvas", "Toggle 200% zoom / Reset fit"),
    ],
};

pub const ES_TEXTS: Texts = Texts {
    app_name: "fuwMediaReproducer",

    open_folder_btn: "Abrir carpeta",
    open_folder_tip: "Abrir carpeta (Ctrl+O)",
    open_file_btn: "Abrir archivo",
    open_file_tip: "Abrir imagen o vídeo (Ctrl+Shift+O)",
    file_dialog_filter: "Imágenes y vídeos",
    subfolders_chk: "Incluir subcarpetas",
    subfolders_tip: "Escanear subcarpetas recursivamente",
    viewer_btn: "Visor",
    viewer_tip: "Modo visor (G)",
    gallery_btn: "Galería",
    gallery_tip: "Cuadrícula de medios (G)",
    search_hint: "Buscar nombre…",
    clear_search_tip: "Limpiar búsqueda",
    filter_tip: "Filtrar, ordenar y presentación",
    sort_label: "Orden",
    sort_asc: "Ascendente",
    sort_desc: "Descendente",
    slideshow_label: "Presentación",
    slideshow_interval_label: "Intervalo",
    strip_tip: "Tira de miniaturas (T)",
    info_tip: "Detalles y EXIF (I)",
    trash_btn: "Mover a la Papelera",
    trash_tip: "Mover a la Papelera (Supr)",
    fullscreen_tip: "Pantalla completa (F / F11)",
    settings_btn: "Ajustes",
    settings_tip: "Ajustes (Ctrl+,)",
    more_tip: "Más opciones",
    help_btn: "Atajos de teclado",

    rot_ccw_tip: "Rotar 90° izq (Shift+R)",
    rot_cw_tip: "Rotar 90° der (R)",
    zoom_out_tip: "Alejar (-)",
    fit_btn: "Ajustar",
    fit_tip: "Ajustar a ventana (0)",
    zoom_in_tip: "Acercar (+)",
    actual_size_tip: "Píxeles exactos 1:1 (1)",

    path_not_found: "Ruta no encontrada",
    path_copied: "Ruta copiada al portapapeles",
    filter_prefix: "Filtro",
    trash_failed_prefix: "No se pudo mover a la papelera",
    moved_to_trash_prefix: "Movido a la Papelera",
    saved_png_prefix: "PNG guardado",
    save_failed_prefix: "Error al guardar",

    image_open_err_prefix: "No se pudo abrir la imagen:",
    loading_image: "Cargando imagen…",
    video_play_err_prefix: "No se pudo reproducir el vídeo:",
    opening_video: "Abriendo vídeo…",
    prev_tip: "Archivo anterior",
    next_tip: "Archivo siguiente",
    play_pause_tip: "Reproducir / Pausar (Espacio)",
    seek_back_tip: "Retroceder 5 s (←)",
    seek_fwd_tip: "Avanzar 5 s (→)",
    prev_frame_tip: "Fotograma anterior (,)",
    next_frame_tip: "Fotograma siguiente (.)",
    speed_tip: "Velocidad",
    loop_tip: "Repetir vídeo (L)",
    mute_tip: "Silenciar (M)",
    video_enhance_tip: "Restauración GPU en tiempo real",
    save_frame_png: "Guardar fotograma actual (Ctrl+S)",
    unindexed_badge: "Indexando…",
    hdr_fallback_badge: "HDR",
    discard_btn: "Cerrar (Esc)",
    cancel_btn: "Cancelar",

    scanning_folder: "Escaneando carpeta…",
    no_filter_matches: "Ningún archivo coincide con el filtro o búsqueda.",
    clear_filters_btn: "Limpiar filtros",
    no_media_found_prefix: "No se encontraron imágenes ni vídeos en:",
    open_another_folder_btn: "Abrir otra carpeta",
    empty_headline: "Suelta fotos y vídeos aquí",
    tagline: "Visor OpenGL 3.3 ultrarrápido, ligero y 100 % offline con previews en ms",
    open_folder_ellipsis: "Abrir carpeta…",
    open_file_ellipsis: "Abrir archivo…",
    drop_hint: "Compatible con 36 formatos de imagen y vídeo",
    drop_overlay_msg: "Suelta una carpeta o archivo aquí",

    gallery_heading: "Galería",
    items_suffix: "archivos",
    size_label: "Tamaño",
    back_to_viewer_btn: "Visor",

    details_heading: "Detalles",
    no_file_selected: "Ningún archivo seleccionado",
    info_position: "Índice",
    info_of: "de",
    info_type: "Tipo",
    kind_video: "Vídeo",
    kind_image: "Imagen",
    info_size: "Tamaño",
    info_modified: "Modificado",
    info_resolution: "Resolución",
    info_icc_color: "Color ICC",
    icc_converted: "Convertido a sRGB",
    icc_direct_srgb: "sRGB directo",
    info_gpu_scaling: "Pipeline",
    info_native_gl: "OpenGL 3.3 (1:1 / Lanczos-3)",
    info_animation: "Animación",
    frames_word: "fotogramas",
    info_video_output: "Res. decodificada",
    info_duration: "Duración",
    info_video_codec: "Códec vídeo",
    info_pixel_pipeline: "Formato píxel",
    info_audio: "Audio",
    no_audio_track: "Sin audio",
    exif_heading: "Metadatos EXIF",
    copy_path_btn: "Copiar ruta",
    open_explorer_btn: "Mostrar en Explorador",

    delete_modal_title: "Mover a la Papelera",
    delete_confirm_prefix: "¿Mover \"",
    delete_confirm_suffix: "\" a la Papelera de reciclaje?",
    skip_confirm_chk: "No volver a preguntar",
    settings_modal_title: "Ajustes",
    settings_tabs: [
        "General",
        "Vídeo y Scrub",
        "Mejora GPU Vídeo",
        "Atajos",
        "Privacidad",
    ],
    settings_tab_subtitles: [
        "Personaliza el tema visual, el idioma y las barras flotantes.",
        "Ajusta la precisión por milisegundos con Media Foundation y la caché.",
        "Activa los shaders GPU OpenGL 3.3 en tiempo real al reproducir vídeo.",
        "Navegación rápida con teclado y ratón en fotos y vídeos.",
        "Diseño 100 % local y sin conexión: cero telemetría ni red.",
    ],
    settings_appearance_heading: "Tema de la interfaz",
    theme_label: "Apariencia",
    theme_desc: "Alterna entre modo Oscuro de estudio y modo Claro luminoso.",
    theme_dark: "Oscuro",
    theme_light: "Claro",
    theme_toggle_tip: "Cambiar modo oscuro / claro",
    language_desc: "Aplica inmediatamente en barra superior, inspector y ajustes.",
    skip_delete_desc: "Envía archivos directamente a la Papelera sin pedir confirmación.",
    hud_drag_tip: "Arrastra para mover la barra (Doble clic para restablecer)",
    reset_bars_label: "Posición de barras flotantes",
    reset_bars_desc: "Devuelve las barras de vídeo y zoom a su posición original.",
    reset_bars_btn: "Restablecer",
    bars_reset_toast: "Posición de las barras restablecida",
    canvas_scrub_heading: "Scrubbing fino sobre el vídeo",
    canvas_scrub_desc: "Mantén pulsado sobre el vídeo y arrastra despacio para avanzar fotograma a fotograma en milisegundos (mantén Shift para más precisión).",
    privacy_badges: [
        "Cero librerías de red compiladas (comprobable en Cargo.toml)",
        "Cero telemetría, analíticas ni subida de fallos",
        "Previsualización Windows Media Foundation ejecutada en RAM",
        "Ciclo de vida limpio con Windows Job Object (sin procesos zombi)",
    ],
    option_off_label: "Desactivado",
    settings_video_heading: "Restauración de vídeo GPU en tiempo real",
    option_video_off_desc: "Conversión exacta GPU YUV→sRGB + croma Catmull-Rom sin filtros extra.",
    video_gpu_label: "GPU Rest.",
    video_gpu_desc: "Debanding en tiempo real a 60+ FPS, deblocking y realce FSR 1.0 en GPU.",
    video_restore_strength_label: "Intensidad",
    enhance_off_btn: "Off",
    enhance_gpu_btn: "GPU",

    settings_scrub_heading: "Previsualización rápida en milisegundos",
    scrub_density_label: "Densidad del storyboard",
    scrub_densities: ["Compacta", "Estándar", "Densa"],
    scrub_density_desc: "Fotogramas clave vía Media Foundation en proceso para preview al instante al pasar el cursor (respaldo FFmpeg para HDR).",
    scrub_disk_cache_label: "Guardar storyboard en caché local QOI",
    scrub_disk_cache_desc: "Desactivado por defecto para máxima privacidad y cero espacio extra en disco.",
    scrub_live_canvas_label: "Previsualizar en lienzo al arrastrar la barra",
    scrub_live_canvas_desc: "Muestra la miniatura en pantalla mientras arrastras antes de aplicar el seek exacto.",
    skip_delete_setting_label: "No pedir confirmación al borrar",

    settings_language_heading: "Idioma de la interfaz",
    settings_privacy_heading: "100 % Local, Offline y Ultraligero",
    settings_privacy_note: "Cero telemetría, cero análisis, cero librerías de red ni modelos de IA. Toda la reproducción, restauración GPU en OpenGL 3.3 y previsualización por Media Foundation ocurre estrictamente en local.",
    info_upscale_off: "GPU estándar (Off)",
    video_badge_gpu: "GPU Rest.",
    help_modal_title: "Atajos de teclado",
    shortcuts: [
        ("Ctrl + O  /  Ctrl + Shift + O", "Abrir carpeta / Abrir archivo"),
        ("Ctrl + F  /  Ctrl + G", "Buscar nombre / Ir al índice #N"),
        ("Ctrl + ,  /  ?", "Abrir Ajustes / Atajos de teclado"),
        ("F  o  F11  /  Esc", "Pantalla completa / Cerrar panel"),
        ("G  /  T  /  I", "Visor↔Galería / Tira / Detalles"),
        ("S  /  Supr", "Presentación / Mover a Papelera"),
        ("A / D  o  RePág / AvPág", "Archivo anterior / siguiente (también en vídeo)"),
        ("← / → (Imágenes)", "Imagen anterior / siguiente"),
        ("Inicio / Fin", "Primer / último archivo"),
        ("Rueda ratón / Arrastrar", "Zoom en cursor / Mover vista"),
        ("Mantener y arrastrar en vídeo", "Avance fino en ms por fotograma (Shift: lento)"),
        ("+ / -  /  0  /  1", "Zoom / Ajustar ventana / Píxeles 1:1"),
        ("R  /  Shift + R  /  N", "Rotar 90° / Alternar Lanczos vs Píxel"),
        ("Espacio", "Reproducir o pausar vídeo (o siguiente foto)"),
        ("← / → (Vídeo)", "Saltar ∓5 s (Shift+←/→ para ∓1 s)"),
        (",  /  .", "Fotograma anterior / siguiente (pausado)"),
        ("↑ / ↓  /  M  /  L", "Volumen ±5% / Silenciar / Bucle"),
        ("Ctrl + S", "Guardar fotograma o imagen en PNG"),
        ("H", "Abrir guía de atajos"),
        ("F12", "Mostrar diagnóstico de scrub y uso de RAM"),
        ("Doble clic en lienzo", "Alternar zoom 200% / Restablecer ajuste"),
    ],
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_is_english_and_toggle_works() {
        assert_eq!(Language::default(), Language::En);
        assert_eq!(Language::En.toggle(), Language::Es);
        assert_eq!(Language::Es.toggle(), Language::En);
        assert_eq!(Language::En.t().open_folder_btn, "Open folder");
        assert_eq!(Language::Es.t().open_folder_btn, "Abrir carpeta");
        assert_ne!(Language::En.t().tagline, Language::Es.t().tagline);
    }
}
