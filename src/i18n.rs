//! Localization support: English (default) and Spanish, with local-only preference persistence.

use std::path::PathBuf;

use crate::settings::AiModelId;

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
    // Top bar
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
    pub sort_asc: &'static str,
    pub sort_desc: &'static str,
    pub sort_dir_tip: &'static str,
    pub rot_ccw_tip: &'static str,
    pub rot_cw_tip: &'static str,
    pub zoom_out_tip: &'static str,
    pub fit_btn: &'static str,
    pub fit_tip: &'static str,
    pub zoom_in_tip: &'static str,
    pub actual_size_tip: &'static str,
    pub auto_btn: &'static str,
    pub auto_tip: &'static str,
    pub strip_btn: &'static str,
    pub strip_tip: &'static str,
    pub info_btn: &'static str,
    pub info_tip: &'static str,
    pub trash_btn: &'static str,
    pub trash_tip: &'static str,
    pub fullscreen_btn: &'static str,
    pub fullscreen_tip: &'static str,
    pub settings_btn: &'static str,
    pub settings_tip: &'static str,
    pub ai_filter_tip: &'static str,
    pub help_tip: &'static str,

    // Toast & error feedback
    pub path_not_found: &'static str,
    pub path_copied: &'static str,
    pub filter_prefix: &'static str,
    pub trash_failed_prefix: &'static str,
    pub moved_to_trash_prefix: &'static str,

    // Viewer & video controls
    pub image_open_err_prefix: &'static str,
    pub loading_image: &'static str,
    pub video_play_err_prefix: &'static str,
    pub opening_video: &'static str,
    pub prev_tip: &'static str,
    pub next_tip: &'static str,
    pub play_pause_tip: &'static str,
    pub prev_frame_tip: &'static str,
    pub next_frame_tip: &'static str,
    pub speed_tip: &'static str,
    pub loop_btn: &'static str,
    pub loop_tip: &'static str,
    pub mute_btn: &'static str,
    pub audio_btn: &'static str,
    pub mute_tip: &'static str,
    pub volume_tip: &'static str,

    // Empty state & drop overlay
    pub scanning_folder: &'static str,
    pub no_filter_matches: &'static str,
    pub clear_filters_btn: &'static str,
    pub no_media_found_prefix: &'static str,
    pub open_another_folder_btn: &'static str,
    pub tagline: &'static str,
    pub open_folder_ellipsis: &'static str,
    pub open_file_ellipsis: &'static str,
    pub drop_hint: &'static str,
    pub drop_overlay_msg: &'static str,

    // Gallery
    pub items_suffix: &'static str,
    pub size_label: &'static str,
    pub back_to_viewer_btn: &'static str,
    pub video_badge: &'static str,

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
    pub info_animation: &'static str,
    pub frames_word: &'static str,
    pub info_decoder: &'static str,
    pub local_ffmpeg: &'static str,
    pub info_video_output: &'static str,
    pub info_duration: &'static str,
    pub info_video_codec: &'static str,
    pub info_pixel_pipeline: &'static str,
    pub info_colorimetry: &'static str,
    pub info_audio: &'static str,
    pub no_audio_track: &'static str,
    pub info_format: &'static str,
    pub exif_heading: &'static str,
    pub full_path_label: &'static str,
    pub copy_path_btn: &'static str,
    pub open_explorer_btn: &'static str,

    // Modals & settings
    pub delete_modal_title: &'static str,
    pub delete_confirm_prefix: &'static str,
    pub delete_confirm_suffix: &'static str,
    pub skip_confirm_chk: &'static str,
    pub cancel_btn: &'static str,
    pub close_btn: &'static str,
    pub settings_modal_title: &'static str,
    pub settings_upscale_heading: &'static str,
    pub option_gpu_label: &'static str,
    pub option_gpu_desc: &'static str,
    pub sharpness_label: &'static str,
    pub option_ai_label: &'static str,
    pub option_ai_desc: &'static str,
    pub ai_model_label: &'static str,
    pub ai_models: [&'static str; 3],
    pub ai_threshold_label: &'static str,
    pub model_status_label: &'static str,
    pub model_installed: &'static str,
    pub model_not_installed: &'static str,
    pub model_verifying: &'static str,
    pub download_btn: &'static str,
    pub retry_download_btn: &'static str,
    pub delete_model_btn: &'static str,
    pub open_models_folder_btn: &'static str,
    pub active_backend_label: &'static str,
    pub backend_not_loaded: &'static str,
    pub settings_language_heading: &'static str,
    pub settings_privacy_heading: &'static str,
    pub settings_privacy_note: &'static str,
    pub ai_badge_ready: &'static str,
    pub ai_badge_busy: &'static str,
    pub ai_badge_downloading: &'static str,
    pub ai_badge_error: &'static str,
    pub help_modal_title: &'static str,
    pub shortcuts: [(&'static str, &'static str); 21],
}

impl Texts {
    pub fn ai_model_name(&self, id: AiModelId) -> &'static str {
        match id {
            AiModelId::ClearReality4x => self.ai_models[0],
            AiModelId::RealEsrGeneral4x => self.ai_models[1],
            AiModelId::UltraSharpV2_4x => self.ai_models[2],
        }
    }
}

pub const EN_TEXTS: Texts = Texts {
    app_name: "fuwMediaReproducer",
    open_folder_btn: "Folder",
    open_folder_tip: "Open folder",
    open_file_btn: "File",
    open_file_tip: "Open image or video",
    file_dialog_filter: "Images and videos",
    subfolders_chk: "Subfolders",
    subfolders_tip: "Include subfolders when scanning",
    viewer_btn: "Viewer",
    viewer_tip: "Viewer mode (G)",
    gallery_btn: "Gallery",
    gallery_tip: "Virtualized gallery grid (G)",
    search_hint: "Search...",
    clear_search_tip: "Clear search",
    sort_asc: "Asc",
    sort_desc: "Desc",
    sort_dir_tip: "Toggle sort direction",
    rot_ccw_tip: "Rotate 90° left (Shift+R)",
    rot_cw_tip: "Rotate 90° right (R)",
    zoom_out_tip: "Zoom out (-)",
    fit_btn: "Fit",
    fit_tip: "Reset fit to window (0)",
    zoom_in_tip: "Zoom in (+)",
    actual_size_tip: "Exact 1:1 physical pixels (1)",
    auto_btn: "Auto",
    auto_tip: "Slideshow autoplay (S)",
    strip_btn: "Strip",
    strip_tip: "Thumbnail strip (T)",
    info_btn: "Info",
    info_tip: "Details and EXIF panel (I)",
    trash_btn: "Trash",
    trash_tip: "Move to Recycle Bin (Del)",
    fullscreen_btn: "Fullscreen",
    fullscreen_tip: "Toggle fullscreen (F / F11)",
    settings_btn: "Settings",
    settings_tip: "Upscaling, AI model & language settings (Ctrl+,)",
    ai_filter_tip: "4× AI Super-Resolution (N toggles Pixels)",
    help_tip: "Keyboard shortcuts (?)",

    path_not_found: "Path not found",
    path_copied: "Path copied to clipboard",
    filter_prefix: "Filter",
    trash_failed_prefix: "Could not move to Recycle Bin",
    moved_to_trash_prefix: "Moved to Recycle Bin",

    image_open_err_prefix: "Could not open image:",
    loading_image: "Loading image...",
    video_play_err_prefix: "Could not play video:",
    opening_video: "Opening video...",
    prev_tip: "Previous (← / A)",
    next_tip: "Next (→ / D)",
    play_pause_tip: "Play / Pause (Space)",
    prev_frame_tip: "Previous frame (,)",
    next_frame_tip: "Next frame (.)",
    speed_tip: "Change playback speed",
    loop_btn: "Loop",
    loop_tip: "Loop video (L)",
    mute_btn: "Muted",
    audio_btn: "Audio",
    mute_tip: "Mute / Unmute (M)",
    volume_tip: "Volume",

    scanning_folder: "Scanning folder...",
    no_filter_matches: "No files match the current filter or search.",
    clear_filters_btn: "Clear filters",
    no_media_found_prefix: "No images or videos found in:",
    open_another_folder_btn: "Open another folder",
    tagline: "Native image & video viewer — 100% offline and private",
    open_folder_ellipsis: "Open folder...",
    open_file_ellipsis: "Open file...",
    drop_hint: "You can also drag and drop a folder or media file here.",
    drop_overlay_msg: "Drop a folder or media file here",

    items_suffix: "items",
    size_label: "Size",
    back_to_viewer_btn: "Back to viewer",
    video_badge: "VIDEO",

    details_heading: "File details",
    no_file_selected: "No file selected",
    info_position: "Position",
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
    info_gpu_scaling: "GPU Scaling",
    info_animation: "Animation",
    frames_word: "frames",
    info_decoder: "Decoder",
    local_ffmpeg: "Local FFmpeg",
    info_video_output: "Video output",
    info_duration: "Duration",
    info_video_codec: "Video codec",
    info_pixel_pipeline: "Pixel / Pipeline",
    info_colorimetry: "Colorimetry",
    info_audio: "Audio",
    no_audio_track: "No audio track",
    info_format: "Format",
    exif_heading: "EXIF metadata",
    full_path_label: "Full path",
    copy_path_btn: "Copy path",
    open_explorer_btn: "Show in Explorer",

    delete_modal_title: "Move to Recycle Bin",
    delete_confirm_prefix: "Move \"",
    delete_confirm_suffix: "\" to the Recycle Bin?",
    skip_confirm_chk: "Do not ask again during this session",
    cancel_btn: "Cancel",
    close_btn: "Close",
    settings_modal_title: "Settings — fuwMediaReproducer",
    settings_upscale_heading: "Zoom Upscaling",
    option_gpu_label: "Option 1: Smart GPU (FSR EASU + RCAS) — Default",
    option_gpu_desc: "Instant edge-directed upscaling + adaptive sharpening in OpenGL 3.3 (works on images and videos, 100% faithful to pixels).",
    sharpness_label: "RCAS Sharpness",
    option_ai_label: "Option 2: Local 4× AI Super-Resolution (ONNX DirectML)",
    option_ai_desc: "Runs a 4× neural network locally on your GPU (or CPU fallback) over zoomed image regions.",
    ai_model_label: "AI Model",
    ai_models: [
        "4x-ClearRealityV1 (Fast · 1.7 MB)",
        "RealESR-General v3 (Balanced · 4.9 MB)",
        "4x-UltraSharp V2 (Max quality · 51.8 MB)",
    ],
    ai_threshold_label: "Trigger zoom",
    model_status_label: "Model status",
    model_installed: "Installed locally",
    model_not_installed: "Not downloaded",
    model_verifying: "Verifying SHA-256...",
    download_btn: "Download model",
    retry_download_btn: "Retry download",
    delete_model_btn: "Delete model",
    open_models_folder_btn: "Open models folder",
    active_backend_label: "Inference backend",
    backend_not_loaded: "Ready (loaded on first zoomed region)",
    settings_language_heading: "Language",
    settings_privacy_heading: "Privacy",
    settings_privacy_note: "All media viewing and AI upscaling stay 100% offline on your PC (ONNX telemetry disabled). A model download only connects to Hugging Face via curl when you select Option 2 and click/choose an uninstalled model, verified with SHA-256.",
    ai_badge_ready: "AI 4×",
    ai_badge_busy: "AI 4×…",
    ai_badge_downloading: "AI · Downloading…",
    ai_badge_error: "AI · Error",
    help_modal_title: "Keyboard Shortcuts — fuwMediaReproducer",
    shortcuts: [
        ("← / →  or  A / D", "Previous / next file"),
        ("Home / End", "First / last file"),
        ("Ctrl + G", "Focus quick jump (#N)"),
        ("Ctrl + ,", "Open / close Settings"),
        ("Mouse Wheel", "Cursor-anchored zoom"),
        ("Drag / Double-click", "Pan view / Toggle 200% zoom"),
        ("+ / -", "Zoom in / out"),
        ("0  /  1", "Fit to window / Exact 1:1 physical pixels"),
        ("N", "Toggle Smart / AI / Exact pixels"),
        ("R  /  Shift + R", "Rotate 90° clockwise / counter-clockwise"),
        ("Space", "Play or pause video (or next image)"),
        (",  /  .", "Previous / next frame (while paused)"),
        ("M  /  L", "Mute / Loop video"),
        ("G", "Toggle Viewer / Gallery grid"),
        ("T", "Show / hide thumbnail strip"),
        ("I", "Show / hide details & EXIF panel"),
        ("S", "Start / stop slideshow"),
        ("F  or  F11", "Toggle fullscreen"),
        ("Delete", "Move current file to Recycle Bin"),
        ("?  or  H", "Show this help"),
        ("Esc", "Close dialog or exit fullscreen"),
    ],
};

pub const ES_TEXTS: Texts = Texts {
    app_name: "fuwMediaReproducer",
    open_folder_btn: "Carpeta",
    open_folder_tip: "Abrir carpeta",
    open_file_btn: "Archivo",
    open_file_tip: "Abrir imagen o vídeo",
    file_dialog_filter: "Imágenes y vídeos",
    subfolders_chk: "Subcarpetas",
    subfolders_tip: "Incluir subcarpetas al escanear",
    viewer_btn: "Visor",
    viewer_tip: "Modo visor (G)",
    gallery_btn: "Galería",
    gallery_tip: "Cuadrícula virtualizada (G)",
    search_hint: "Buscar...",
    clear_search_tip: "Limpiar búsqueda",
    sort_asc: "Asc",
    sort_desc: "Desc",
    sort_dir_tip: "Cambiar sentido de orden",
    rot_ccw_tip: "Rotar 90° izq (Shift+R)",
    rot_cw_tip: "Rotar 90° der (R)",
    zoom_out_tip: "Alejar (-)",
    fit_btn: "Ajustar",
    fit_tip: "Restablecer ajuste a ventana (0)",
    zoom_in_tip: "Acercar (+)",
    actual_size_tip: "Píxeles exactos 1:1 (1)",
    auto_btn: "Auto",
    auto_tip: "Presentación automática (S)",
    strip_btn: "Tira",
    strip_tip: "Tira de miniaturas (T)",
    info_btn: "Info",
    info_tip: "Panel de detalles y EXIF (I)",
    trash_btn: "Papelera",
    trash_tip: "Mover a la Papelera (Supr)",
    fullscreen_btn: "Pantalla",
    fullscreen_tip: "Pantalla completa (F / F11)",
    settings_btn: "Ajustes",
    settings_tip: "Escalado, modelo IA e idioma (Ctrl+,)",
    ai_filter_tip: "Super-resolución IA 4× (N alterna Píxeles)",
    help_tip: "Atajos de teclado (?)",

    path_not_found: "Ruta no encontrada",
    path_copied: "Ruta copiada al portapapeles",
    filter_prefix: "Filtro",
    trash_failed_prefix: "No se pudo mover a la papelera",
    moved_to_trash_prefix: "Movido a la Papelera",

    image_open_err_prefix: "No se pudo abrir la imagen:",
    loading_image: "Cargando imagen...",
    video_play_err_prefix: "No se pudo reproducir el vídeo:",
    opening_video: "Abriendo vídeo...",
    prev_tip: "Anterior (← / A)",
    next_tip: "Siguiente (→ / D)",
    play_pause_tip: "Reproducir / Pausar (Espacio)",
    prev_frame_tip: "Fotograma anterior (,)",
    next_frame_tip: "Fotograma siguiente (.)",
    speed_tip: "Cambiar velocidad",
    loop_btn: "Bucle",
    loop_tip: "Repetir vídeo (L)",
    mute_btn: "Silencio",
    audio_btn: "Audio",
    mute_tip: "Silenciar (M)",
    volume_tip: "Volumen",

    scanning_folder: "Escaneando carpeta...",
    no_filter_matches: "Ningún archivo coincide con el filtro o búsqueda actual.",
    clear_filters_btn: "Limpiar filtros",
    no_media_found_prefix: "No se encontraron imágenes ni vídeos en:",
    open_another_folder_btn: "Abrir otra carpeta",
    tagline: "Visor nativo de imágenes y vídeos — 100 % offline y privado",
    open_folder_ellipsis: "Abrir carpeta...",
    open_file_ellipsis: "Abrir archivo...",
    drop_hint: "También puedes arrastrar una carpeta o archivo aquí.",
    drop_overlay_msg: "Suelta una carpeta o archivo multimedia aquí",

    items_suffix: "elementos",
    size_label: "Tamaño",
    back_to_viewer_btn: "Volver al visor",
    video_badge: "VÍDEO",

    details_heading: "Detalles del archivo",
    no_file_selected: "Ningún archivo seleccionado",
    info_position: "Posición",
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
    info_gpu_scaling: "Escalado GPU",
    info_animation: "Animación",
    frames_word: "fotogramas",
    info_decoder: "Decodificador",
    local_ffmpeg: "FFmpeg local",
    info_video_output: "Salida vídeo",
    info_duration: "Duración",
    info_video_codec: "Códec vídeo",
    info_pixel_pipeline: "Píxel / Pipeline",
    info_colorimetry: "Colorimetría",
    info_audio: "Audio",
    no_audio_track: "Sin pista de audio",
    info_format: "Formato",
    exif_heading: "Metadatos EXIF",
    full_path_label: "Ruta completa",
    copy_path_btn: "Copiar ruta",
    open_explorer_btn: "Abrir en Explorador",

    delete_modal_title: "Mover a la Papelera",
    delete_confirm_prefix: "¿Mover \"",
    delete_confirm_suffix: "\" a la Papelera de reciclaje?",
    skip_confirm_chk: "No volver a preguntar en esta sesión",
    cancel_btn: "Cancelar",
    close_btn: "Cerrar",
    settings_modal_title: "Ajustes — fuwMediaReproducer",
    settings_upscale_heading: "Escalado al hacer zoom",
    option_gpu_label: "Opción 1: GPU Inteligente (FSR EASU + RCAS) — Por defecto",
    option_gpu_desc: "Escalado instantáneo dirigido por bordes + nitidez adaptativa en OpenGL 3.3 (funciona en imágenes y vídeos, 100 % fiel a los píxeles).",
    sharpness_label: "Nitidez RCAS",
    option_ai_label: "Opción 2: Super-Resolución IA 4× local (ONNX DirectML)",
    option_ai_desc: "Ejecuta una red neuronal 4× localmente en tu GPU (o CPU como respaldo) sobre la zona ampliada de la imagen.",
    ai_model_label: "Modelo IA",
    ai_models: [
        "4x-ClearRealityV1 (Rápido · 1,7 MB)",
        "RealESR-General v3 (Equilibrado · 4,9 MB)",
        "4x-UltraSharp V2 (Máxima calidad · 51,8 MB)",
    ],
    ai_threshold_label: "Activar al zoom",
    model_status_label: "Estado del modelo",
    model_installed: "Instalado localmente",
    model_not_installed: "No descargado",
    model_verifying: "Verificando SHA-256...",
    download_btn: "Descargar modelo",
    retry_download_btn: "Reintentar descarga",
    delete_model_btn: "Eliminar modelo",
    open_models_folder_btn: "Abrir carpeta de modelos",
    active_backend_label: "Motor de inferencia",
    backend_not_loaded: "Listo (se carga al ampliar una zona)",
    settings_language_heading: "Idioma",
    settings_privacy_heading: "Privacidad",
    settings_privacy_note: "Todo el visionado y el escalado IA son 100 % locales en tu PC (telemetría ONNX desactivada). Solo se descarga un archivo .onnx desde Hugging Face mediante curl si activas la Opción 2 y eliges un modelo no descargado, verificado con SHA-256.",
    ai_badge_ready: "IA 4×",
    ai_badge_busy: "IA 4×…",
    ai_badge_downloading: "IA · Descargando…",
    ai_badge_error: "IA · Error",
    help_modal_title: "Atajos de teclado — fuwMediaReproducer",
    shortcuts: [
        ("← / →  o  A / D", "Archivo anterior / siguiente"),
        ("Inicio / Fin", "Primer / último archivo"),
        ("Ctrl + G", "Ir al número de archivo (#N)"),
        ("Ctrl + ,", "Abrir / cerrar Ajustes"),
        ("Rueda ratón", "Zoom centrado en el cursor"),
        ("Arrastrar / Doble clic", "Mover imagen / Alternar zoom 200%"),
        ("+ / -", "Acercar / alejar zoom"),
        ("0  /  1", "Ajustar a ventana / Píxeles exactos 1:1"),
        ("N", "Alternar Smart / IA / Píxeles exactos"),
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
        assert_eq!(Language::En.t().open_folder_btn, "Folder");
        assert_eq!(Language::Es.t().open_folder_btn, "Carpeta");
        assert_ne!(Language::En.t().tagline, Language::Es.t().tagline);
    }
}
