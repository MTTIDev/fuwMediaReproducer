//! Persistent user settings for real-time GPU video restoration and scrubbing.

use std::path::{Path, PathBuf};

/// Studio UI color theme preference.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ThemeMode {
    #[default]
    Dark,
    Light,
}

impl ThemeMode {
    fn as_str(self) -> &'static str {
        match self {
            ThemeMode::Dark => "dark",
            ThemeMode::Light => "light",
        }
    }

    fn from_str_lossy(s: &str) -> Self {
        match s {
            "light" => ThemeMode::Light,
            _ => ThemeMode::Dark,
        }
    }
}

/// Real-time enhancement strategy for video playback.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum VideoEnhanceMode {
    /// Default: exact GPU YUV->sRGB + Lanczos/Catmull-Rom presentation without extra restoration.
    #[default]
    Off,
    /// Real-time GPU deband + edge-preserving deblock/denoise + FSR 1.0 EASU/RCAS sharpening.
    GpuRestore,
}

impl VideoEnhanceMode {
    fn as_str(self) -> &'static str {
        match self {
            VideoEnhanceMode::Off => "off",
            VideoEnhanceMode::GpuRestore => "gpu_restore",
        }
    }

    fn from_str_lossy(s: &str) -> Self {
        match s {
            "gpu_restore" => VideoEnhanceMode::GpuRestore,
            _ => VideoEnhanceMode::Off,
        }
    }
}

/// Preferred default GPU texture scaling filter when viewing still images.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ImageFilterPref {
    #[default]
    SharpLanczos,
    PixelNearest,
}

impl ImageFilterPref {
    fn as_str(self) -> &'static str {
        match self {
            ImageFilterPref::SharpLanczos => "lanczos",
            ImageFilterPref::PixelNearest => "pixel",
        }
    }

    fn from_str_lossy(s: &str) -> Self {
        match s {
            "pixel" => ImageFilterPref::PixelNearest,
            _ => ImageFilterPref::SharpLanczos,
        }
    }
}

/// Initial zoom mode when opening a still image.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ImageOpenZoom {
    #[default]
    Fit,
    ActualSize,
}

impl ImageOpenZoom {
    fn as_str(self) -> &'static str {
        match self {
            ImageOpenZoom::Fit => "fit",
            ImageOpenZoom::ActualSize => "actual",
        }
    }

    fn from_str_lossy(s: &str) -> Self {
        match s {
            "actual" => ImageOpenZoom::ActualSize,
            _ => ImageOpenZoom::Fit,
        }
    }
}

#[inline]
fn sanitize_slideshow_secs(secs: u64) -> u64 {
    match secs {
        0..=2 => 2,
        3..=4 => 3,
        5..=7 => 5,
        _ => 10,
    }
}

/// Storyboard pre-warm anchor density for instant 0 ms video scrub previews.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StoryboardDensity {
    Compact,
    #[default]
    Standard,
    Dense,
}

impl StoryboardDensity {
    fn as_str(self) -> &'static str {
        match self {
            StoryboardDensity::Compact => "compact",
            StoryboardDensity::Standard => "standard",
            StoryboardDensity::Dense => "dense",
        }
    }

    fn from_str_lossy(s: &str) -> Self {
        match s {
            "compact" => StoryboardDensity::Compact,
            "dense" => StoryboardDensity::Dense,
            _ => StoryboardDensity::Standard,
        }
    }
}

#[inline]
fn clamp_finite(val: f32, default: f32, min: f32, max: f32) -> f32 {
    if val.is_finite() {
        val.clamp(min, max)
    } else {
        default
    }
}

#[inline]
fn sanitize_norm_pos(pos: Option<[f32; 2]>) -> Option<[f32; 2]> {
    let [x, y] = pos?;
    if x.is_finite() && y.is_finite() {
        Some([x.clamp(0.0, 1.0), y.clamp(0.0, 1.0)])
    } else {
        None
    }
}

fn parse_norm_pos(val: Option<&serde_json::Value>) -> Option<[f32; 2]> {
    let arr = val?.as_array()?;
    if arr.len() < 2 {
        return None;
    }
    let x = arr[0].as_f64()? as f32;
    let y = arr[1].as_f64()? as f32;
    sanitize_norm_pos(Some([x, y]))
}

/// Application settings persisted locally as JSON (never synced to any server).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AppSettings {
    pub theme_mode: ThemeMode,
    pub image_filter: ImageFilterPref,
    pub image_open_zoom: ImageOpenZoom,
    pub show_filmstrip: bool,
    pub slideshow_secs: u64,

    pub video_enhance_mode: VideoEnhanceMode,
    pub video_restore_strength: f32,

    pub scrub_density: StoryboardDensity,
    pub scrub_disk_cache: bool,
    pub scrub_live_canvas: bool,

    pub video_hud_pos: Option<[f32; 2]>,
    pub image_hud_pos: Option<[f32; 2]>,

    pub skip_delete_confirm: bool,
    pub default_app_prompt_dismissed: bool,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            theme_mode: ThemeMode::Dark,
            image_filter: ImageFilterPref::SharpLanczos,
            image_open_zoom: ImageOpenZoom::Fit,
            show_filmstrip: true,
            slideshow_secs: 3,

            video_enhance_mode: VideoEnhanceMode::Off,
            video_restore_strength: 0.65,

            scrub_density: StoryboardDensity::Standard,
            scrub_disk_cache: false,
            scrub_live_canvas: true,

            video_hud_pos: None,
            image_hud_pos: None,

            skip_delete_confirm: false,
            default_app_prompt_dismissed: false,
        }
    }
}

impl AppSettings {
    /// Clamps numeric settings to valid bounds and replaces non-finite values with defaults.
    pub fn sanitized(mut self) -> Self {
        let def = Self::default();
        self.slideshow_secs = sanitize_slideshow_secs(self.slideshow_secs);
        self.video_restore_strength = clamp_finite(
            self.video_restore_strength,
            def.video_restore_strength,
            0.0,
            1.0,
        );
        self.video_hud_pos = sanitize_norm_pos(self.video_hud_pos);
        self.image_hud_pos = sanitize_norm_pos(self.image_hud_pos);
        self
    }

    pub fn to_json_string(&self) -> String {
        let s = self.sanitized();
        let val = serde_json::json!({
            "theme_mode": s.theme_mode.as_str(),
            "image_filter": s.image_filter.as_str(),
            "image_open_zoom": s.image_open_zoom.as_str(),
            "show_filmstrip": s.show_filmstrip,
            "slideshow_secs": s.slideshow_secs,
            "video_enhance_mode": s.video_enhance_mode.as_str(),
            "video_restore_strength": s.video_restore_strength,
            "scrub_density": s.scrub_density.as_str(),
            "scrub_disk_cache": s.scrub_disk_cache,
            "scrub_live_canvas": s.scrub_live_canvas,
            "video_hud_pos": s.video_hud_pos,
            "image_hud_pos": s.image_hud_pos,
            "skip_delete_confirm": s.skip_delete_confirm,
            "default_app_prompt_dismissed": s.default_app_prompt_dismissed,
        });
        serde_json::to_string_pretty(&val).unwrap_or_else(|_| "{}".to_string())
    }

    pub fn from_json_str(raw: &str) -> Self {
        let Ok(val) = serde_json::from_str::<serde_json::Value>(raw) else {
            return Self::default();
        };
        let mut s = Self::default();
        if let Some(tm) = val.get("theme_mode").and_then(|v| v.as_str()) {
            s.theme_mode = ThemeMode::from_str_lossy(tm);
        }
        if let Some(imf) = val.get("image_filter").and_then(|v| v.as_str()) {
            s.image_filter = ImageFilterPref::from_str_lossy(imf);
        }
        if let Some(iz) = val.get("image_open_zoom").and_then(|v| v.as_str()) {
            s.image_open_zoom = ImageOpenZoom::from_str_lossy(iz);
        }
        if let Some(sf) = val.get("show_filmstrip").and_then(|v| v.as_bool()) {
            s.show_filmstrip = sf;
        }
        if let Some(ss) = val.get("slideshow_secs").and_then(|v| v.as_u64()) {
            s.slideshow_secs = ss;
        }
        if let Some(vm) = val.get("video_enhance_mode").and_then(|v| v.as_str()) {
            s.video_enhance_mode = VideoEnhanceMode::from_str_lossy(vm);
        }
        if let Some(vs) = val.get("video_restore_strength").and_then(|v| v.as_f64()) {
            s.video_restore_strength = vs as f32;
        }
        if let Some(sd) = val.get("scrub_density").and_then(|v| v.as_str()) {
            s.scrub_density = StoryboardDensity::from_str_lossy(sd);
        }
        if let Some(dc) = val.get("scrub_disk_cache").and_then(|v| v.as_bool()) {
            s.scrub_disk_cache = dc;
        }
        if let Some(lc) = val.get("scrub_live_canvas").and_then(|v| v.as_bool()) {
            s.scrub_live_canvas = lc;
        }
        s.video_hud_pos = parse_norm_pos(val.get("video_hud_pos"));
        s.image_hud_pos = parse_norm_pos(val.get("image_hud_pos"));
        if let Some(sk) = val.get("skip_delete_confirm").and_then(|v| v.as_bool()) {
            s.skip_delete_confirm = sk;
        }
        if let Some(dp) = val
            .get("default_app_prompt_dismissed")
            .and_then(|v| v.as_bool())
        {
            s.default_app_prompt_dismissed = dp;
        }
        s.sanitized()
    }

    pub fn settings_path() -> Option<PathBuf> {
        std::env::var_os("LOCALAPPDATA")
            .or_else(|| std::env::var_os("XDG_CONFIG_HOME"))
            .or_else(|| std::env::var_os("HOME"))
            .map(|base| PathBuf::from(base).join("fuwMediaReproducer").join("settings.json"))
    }

    pub fn load() -> Self {
        let Some(path) = Self::settings_path() else {
            return Self::default();
        };
        Self::load_from(&path)
    }

    pub fn load_from(path: &Path) -> Self {
        match std::fs::read_to_string(path) {
            Ok(raw) => Self::from_json_str(&raw),
            Err(_) => Self::default(),
        }
    }

    pub fn save(&self) {
        let Some(path) = Self::settings_path() else {
            return;
        };
        self.save_to(&path);
    }

    pub fn save_to(&self, path: &Path) {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::write(path, self.to_json_string());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn defaults_and_round_trip() {
        let def = AppSettings::default();
        assert_eq!(def.theme_mode, ThemeMode::Dark);
        assert_eq!(def.image_filter, ImageFilterPref::SharpLanczos);
        assert_eq!(def.image_open_zoom, ImageOpenZoom::Fit);
        assert!(def.show_filmstrip);
        assert_eq!(def.slideshow_secs, 3);
        assert_eq!(def.video_enhance_mode, VideoEnhanceMode::Off);
        assert!((def.video_restore_strength - 0.65).abs() < 1e-6);
        assert_eq!(def.scrub_density, StoryboardDensity::Standard);
        assert!(!def.scrub_disk_cache);
        assert!(def.scrub_live_canvas);
        assert_eq!(def.video_hud_pos, None);
        assert_eq!(def.image_hud_pos, None);
        assert!(!def.skip_delete_confirm);
        assert!(!def.default_app_prompt_dismissed);

        let custom = AppSettings {
            theme_mode: ThemeMode::Light,
            image_filter: ImageFilterPref::PixelNearest,
            image_open_zoom: ImageOpenZoom::ActualSize,
            show_filmstrip: false,
            slideshow_secs: 10,
            video_enhance_mode: VideoEnhanceMode::GpuRestore,
            video_restore_strength: 0.80,
            scrub_density: StoryboardDensity::Dense,
            scrub_disk_cache: true,
            scrub_live_canvas: false,
            video_hud_pos: Some([0.25, 0.85]),
            image_hud_pos: Some([0.90, 0.15]),
            skip_delete_confirm: true,
            default_app_prompt_dismissed: true,
        };
        let parsed = AppSettings::from_json_str(&custom.to_json_string());
        assert_eq!(parsed, custom);
    }

    #[test]
    fn legacy_json_preserves_new_defaults() {
        let legacy = r#"{"upscale_mode":"ai_super_res","gpu_sharpness":0.8,"ai_model":"ultrasharp_v2_4x","video_enhance_mode":"ai_realtime","video_restore_strength":0.65,"reconstruct_mode":"flux_realistic"}"#;
        let parsed = AppSettings::from_json_str(legacy);
        assert_eq!(parsed, AppSettings::default());
    }

    #[test]
    fn clamps_and_handles_corrupt_json() {
        let parsed = AppSettings::from_json_str(
            r#"{"theme_mode":"light","video_enhance_mode":"bogus","video_restore_strength":-1.0,"video_hud_pos":[-0.4,1.7]}"#,
        );
        assert_eq!(parsed.theme_mode, ThemeMode::Light);
        assert_eq!(parsed.video_enhance_mode, VideoEnhanceMode::Off);
        assert!(parsed.video_restore_strength.abs() < 1e-6);
        assert_eq!(parsed.video_hud_pos, Some([0.0, 1.0]));

        let nan_sanitized = AppSettings {
            video_restore_strength: f32::NEG_INFINITY,
            image_hud_pos: Some([f32::NAN, 0.5]),
            ..Default::default()
        }
        .sanitized();
        assert!((nan_sanitized.video_restore_strength - 0.65).abs() < 1e-6);
        assert_eq!(nan_sanitized.image_hud_pos, None);

        assert_eq!(AppSettings::from_json_str("{not json!!"), AppSettings::default());
    }

    #[test]
    fn save_and_load_file() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir()
            .join(format!("fuw_settings_test_{}_{}", std::process::id(), nanos))
            .join("settings.json");

        let s = AppSettings {
            video_enhance_mode: VideoEnhanceMode::GpuRestore,
            video_restore_strength: 0.55,
            ..Default::default()
        };
        s.save_to(&path);
        let loaded = AppSettings::load_from(&path);
        assert_eq!(loaded, s);

        if let Some(dir) = path.parent() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}
