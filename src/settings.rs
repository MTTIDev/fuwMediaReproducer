//! Persistent user settings for enhancement, paused-frame AI reconstruction, and scrubbing.

use std::path::{Path, PathBuf};

/// Zoom upscaling strategy used when magnifying images.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum UpscaleMode {
    /// Default: faithful OpenGL 3.3 presentation without extra enhancement shaders.
    #[default]
    Off,
    /// Mode 1: real-time GPU FSR 1.0 EASU + RCAS shader.
    GpuSmart,
    /// Mode 2: local ONNX 4x AI super-resolution on zoomed regions.
    AiSuperRes,
}

impl UpscaleMode {
    fn as_str(self) -> &'static str {
        match self {
            UpscaleMode::Off => "off",
            UpscaleMode::GpuSmart => "gpu_smart",
            UpscaleMode::AiSuperRes => "ai_super_res",
        }
    }

    fn from_str_lossy(s: &str) -> Self {
        match s {
            "gpu_smart" => UpscaleMode::GpuSmart,
            "ai_super_res" => UpscaleMode::AiSuperRes,
            _ => UpscaleMode::Off,
        }
    }
}

/// Real-time enhancement strategy for video playback.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum VideoEnhanceMode {
    /// Default: exact GPU YUV->sRGB + Lanczos/Catmull-Rom presentation without restoration/AI.
    #[default]
    Off,
    /// Mode 1: real-time GPU deband + edge-preserving deblock/denoise + FSR EASU/RCAS.
    GpuRestore,
    /// Mode 2: local real-time ONNX DirectML/CPU super-resolution & restoration.
    AiRealtime,
}

impl VideoEnhanceMode {
    fn as_str(self) -> &'static str {
        match self {
            VideoEnhanceMode::Off => "off",
            VideoEnhanceMode::GpuRestore => "gpu_restore",
            VideoEnhanceMode::AiRealtime => "ai_realtime",
        }
    }

    fn from_str_lossy(s: &str) -> Self {
        match s {
            "gpu_restore" => VideoEnhanceMode::GpuRestore,
            "ai_realtime" => VideoEnhanceMode::AiRealtime,
            _ => VideoEnhanceMode::Off,
        }
    }
}

/// Strategy for paused-frame high-power AI scene reconstruction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ReconstructMode {
    /// Automatically chooses Scene AI (PiSA-SR) when installed, or Sharp/Fast within the time budget.
    #[default]
    Auto,
    /// Prefer 1-step PiSA-SR generative diffusion to reconstruct natural skin, anatomy, animals & foliage.
    SceneDiffusion,
    /// Prefer 4x-UltraSharp V2 (DAT2) maximum structural / crisp text reconstruction quality.
    Quality,
    /// Prefer 4xNomosWebPhoto RealPLKSR fast pure-convolution restoration.
    Fast,
}

impl ReconstructMode {
    fn as_str(self) -> &'static str {
        match self {
            ReconstructMode::Auto => "auto",
            ReconstructMode::SceneDiffusion => "scene_diffusion",
            ReconstructMode::Quality => "quality",
            ReconstructMode::Fast => "fast",
        }
    }

    fn from_str_lossy(s: &str) -> Self {
        match s {
            "scene_diffusion" => ReconstructMode::SceneDiffusion,
            "quality" => ReconstructMode::Quality,
            "fast" => ReconstructMode::Fast,
            _ => ReconstructMode::Auto,
        }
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

/// Selectable local ONNX models for image, real-time video, and paused-frame reconstruction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum AiModelId {
    #[default]
    ClearReality4x,
    RealEsrGeneral4x,
    UltraSharpV2_4x,
    Span2xFast,
    NomosCompact2x,
    SuperScaleSpan1x,
    RealWebPhotoDat2_4x,
    NomosWebPhotoPlksr4x,
    PisaSrDiffusion,
}

impl AiModelId {
    pub const ALL: [AiModelId; 8] = [
        AiModelId::ClearReality4x,
        AiModelId::RealEsrGeneral4x,
        AiModelId::UltraSharpV2_4x,
        AiModelId::Span2xFast,
        AiModelId::NomosCompact2x,
        AiModelId::SuperScaleSpan1x,
        AiModelId::NomosWebPhotoPlksr4x,
        AiModelId::PisaSrDiffusion,
    ];

    pub const IMAGE_MODELS: [AiModelId; 3] = [
        AiModelId::ClearReality4x,
        AiModelId::RealEsrGeneral4x,
        AiModelId::UltraSharpV2_4x,
    ];

    pub const VIDEO_MODELS: [AiModelId; 4] = [
        AiModelId::Span2xFast,
        AiModelId::NomosCompact2x,
        AiModelId::SuperScaleSpan1x,
        AiModelId::ClearReality4x,
    ];

    pub const RECONSTRUCT_MODELS: [AiModelId; 3] = [
        AiModelId::PisaSrDiffusion,
        AiModelId::NomosWebPhotoPlksr4x,
        AiModelId::UltraSharpV2_4x,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            AiModelId::ClearReality4x => "clear_reality_4x",
            AiModelId::RealEsrGeneral4x => "realesr_general_4x",
            AiModelId::UltraSharpV2_4x => "ultrasharp_v2_4x",
            AiModelId::Span2xFast => "span_2x_fast",
            AiModelId::NomosCompact2x => "nomos_compact_2x",
            AiModelId::SuperScaleSpan1x => "superscale_span_1x",
            AiModelId::RealWebPhotoDat2_4x => "realwebphoto_v4_dat2_4x",
            AiModelId::NomosWebPhotoPlksr4x => "nomoswebphoto_realplksr_4x",
            AiModelId::PisaSrDiffusion => "pisa_sr_diffusion",
        }
    }

    fn from_str_lossy(s: &str, default: Self) -> Self {
        match s {
            "clear_reality_4x" => AiModelId::ClearReality4x,
            "realesr_general_4x" => AiModelId::RealEsrGeneral4x,
            "ultrasharp_v2_4x" => AiModelId::UltraSharpV2_4x,
            "span_2x_fast" => AiModelId::Span2xFast,
            "nomos_compact_2x" => AiModelId::NomosCompact2x,
            "superscale_span_1x" => AiModelId::SuperScaleSpan1x,
            "realwebphoto_v4_dat2_4x" => AiModelId::RealWebPhotoDat2_4x,
            "nomoswebphoto_realplksr_4x" => AiModelId::NomosWebPhotoPlksr4x,
            "pisa_sr_diffusion" => AiModelId::PisaSrDiffusion,
            _ => default,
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

/// Application settings persisted locally as JSON (never synced to any server).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AppSettings {
    pub upscale_mode: UpscaleMode,
    pub gpu_sharpness: f32,
    pub ai_model: AiModelId,
    pub ai_zoom_threshold: f32,
    pub video_enhance_mode: VideoEnhanceMode,
    pub video_restore_strength: f32,
    pub video_ai_model: AiModelId,

    pub reconstruct_mode: ReconstructMode,
    pub reconstruct_budget_secs: f32,
    pub reconstruct_prewarm: bool,
    pub reconstruct_ms_per_tile_dat2: f32,
    pub reconstruct_ms_per_tile_plksr: f32,
    pub reconstruct_ms_per_tile_ultrasharp: f32,
    pub reconstruct_ms_per_tile_pisa: f32,

    pub scrub_density: StoryboardDensity,
    pub scrub_disk_cache: bool,
    pub scrub_live_canvas: bool,

    pub skip_delete_confirm: bool,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            upscale_mode: UpscaleMode::Off,
            gpu_sharpness: 0.60,
            ai_model: AiModelId::ClearReality4x,
            ai_zoom_threshold: 1.5,
            video_enhance_mode: VideoEnhanceMode::Off,
            video_restore_strength: 0.65,
            video_ai_model: AiModelId::Span2xFast,

            reconstruct_mode: ReconstructMode::Auto,
            reconstruct_budget_secs: 4.0,
            reconstruct_prewarm: true,
            reconstruct_ms_per_tile_dat2: 0.0,
            reconstruct_ms_per_tile_plksr: 0.0,
            reconstruct_ms_per_tile_ultrasharp: 0.0,
            reconstruct_ms_per_tile_pisa: 0.0,

            scrub_density: StoryboardDensity::Standard,
            scrub_disk_cache: false,
            scrub_live_canvas: true,

            skip_delete_confirm: false,
        }
    }
}

impl AppSettings {
    /// Clamps numeric settings to valid bounds and replaces non-finite values with defaults.
    pub fn sanitized(mut self) -> Self {
        let def = Self::default();
        self.gpu_sharpness = clamp_finite(self.gpu_sharpness, def.gpu_sharpness, 0.0, 1.0);
        self.ai_zoom_threshold =
            clamp_finite(self.ai_zoom_threshold, def.ai_zoom_threshold, 1.25, 4.0);
        self.video_restore_strength = clamp_finite(
            self.video_restore_strength,
            def.video_restore_strength,
            0.0,
            1.0,
        );
        self.reconstruct_budget_secs = clamp_finite(
            self.reconstruct_budget_secs,
            def.reconstruct_budget_secs,
            2.0,
            8.0,
        );
        self.reconstruct_ms_per_tile_dat2 = clamp_finite(
            self.reconstruct_ms_per_tile_dat2,
            def.reconstruct_ms_per_tile_dat2,
            0.0,
            10_000.0,
        );
        self.reconstruct_ms_per_tile_plksr = clamp_finite(
            self.reconstruct_ms_per_tile_plksr,
            def.reconstruct_ms_per_tile_plksr,
            0.0,
            10_000.0,
        );
        self.reconstruct_ms_per_tile_ultrasharp = clamp_finite(
            self.reconstruct_ms_per_tile_ultrasharp,
            def.reconstruct_ms_per_tile_ultrasharp,
            0.0,
            60_000.0,
        );
        self.reconstruct_ms_per_tile_pisa = clamp_finite(
            self.reconstruct_ms_per_tile_pisa,
            def.reconstruct_ms_per_tile_pisa,
            0.0,
            60_000.0,
        );
        self
    }

    pub fn ms_per_tile_for(&self, model: AiModelId) -> Option<f32> {
        let v = match model {
            AiModelId::RealWebPhotoDat2_4x => self.reconstruct_ms_per_tile_dat2,
            AiModelId::NomosWebPhotoPlksr4x => self.reconstruct_ms_per_tile_plksr,
            AiModelId::UltraSharpV2_4x => self.reconstruct_ms_per_tile_ultrasharp,
            AiModelId::PisaSrDiffusion => self.reconstruct_ms_per_tile_pisa,
            _ => 0.0,
        };
        (v > 0.0).then_some(v)
    }

    pub fn update_ms_per_tile_ema(&mut self, model: AiModelId, measured_ms: f32) {
        if !measured_ms.is_finite() || measured_ms <= 0.0 {
            return;
        }
        let slot = match model {
            AiModelId::RealWebPhotoDat2_4x => &mut self.reconstruct_ms_per_tile_dat2,
            AiModelId::NomosWebPhotoPlksr4x => &mut self.reconstruct_ms_per_tile_plksr,
            AiModelId::UltraSharpV2_4x => &mut self.reconstruct_ms_per_tile_ultrasharp,
            AiModelId::PisaSrDiffusion => &mut self.reconstruct_ms_per_tile_pisa,
            _ => return,
        };
        *slot = if *slot <= 0.0 {
            measured_ms
        } else {
            *slot * 0.7 + measured_ms * 0.3
        }
        .clamp(1.0, 60_000.0);
    }

    pub fn to_json_string(&self) -> String {
        let s = self.sanitized();
        let val = serde_json::json!({
            "upscale_mode": s.upscale_mode.as_str(),
            "gpu_sharpness": s.gpu_sharpness,
            "ai_model": s.ai_model.as_str(),
            "ai_zoom_threshold": s.ai_zoom_threshold,
            "video_enhance_mode": s.video_enhance_mode.as_str(),
            "video_restore_strength": s.video_restore_strength,
            "video_ai_model": s.video_ai_model.as_str(),
            "reconstruct_mode": s.reconstruct_mode.as_str(),
            "reconstruct_budget_secs": s.reconstruct_budget_secs,
            "reconstruct_prewarm": s.reconstruct_prewarm,
            "reconstruct_ms_per_tile_dat2": s.reconstruct_ms_per_tile_dat2,
            "reconstruct_ms_per_tile_plksr": s.reconstruct_ms_per_tile_plksr,
            "reconstruct_ms_per_tile_ultrasharp": s.reconstruct_ms_per_tile_ultrasharp,
            "reconstruct_ms_per_tile_pisa": s.reconstruct_ms_per_tile_pisa,
            "scrub_density": s.scrub_density.as_str(),
            "scrub_disk_cache": s.scrub_disk_cache,
            "scrub_live_canvas": s.scrub_live_canvas,
            "skip_delete_confirm": s.skip_delete_confirm,
        });
        serde_json::to_string_pretty(&val).unwrap_or_else(|_| "{}".to_string())
    }

    pub fn from_json_str(raw: &str) -> Self {
        let Ok(val) = serde_json::from_str::<serde_json::Value>(raw) else {
            return Self::default();
        };
        let mut s = Self::default();
        if let Some(m) = val.get("upscale_mode").and_then(|v| v.as_str()) {
            s.upscale_mode = UpscaleMode::from_str_lossy(m);
        }
        if let Some(sh) = val.get("gpu_sharpness").and_then(|v| v.as_f64()) {
            s.gpu_sharpness = sh as f32;
        }
        if let Some(model) = val.get("ai_model").and_then(|v| v.as_str()) {
            s.ai_model = AiModelId::from_str_lossy(model, s.ai_model);
        }
        if let Some(th) = val.get("ai_zoom_threshold").and_then(|v| v.as_f64()) {
            s.ai_zoom_threshold = th as f32;
        }
        if let Some(vm) = val.get("video_enhance_mode").and_then(|v| v.as_str()) {
            s.video_enhance_mode = VideoEnhanceMode::from_str_lossy(vm);
        }
        if let Some(vs) = val.get("video_restore_strength").and_then(|v| v.as_f64()) {
            s.video_restore_strength = vs as f32;
        }
        if let Some(vmodel) = val.get("video_ai_model").and_then(|v| v.as_str()) {
            s.video_ai_model = AiModelId::from_str_lossy(vmodel, s.video_ai_model);
        }
        if let Some(rm) = val.get("reconstruct_mode").and_then(|v| v.as_str()) {
            s.reconstruct_mode = ReconstructMode::from_str_lossy(rm);
        }
        if let Some(rb) = val.get("reconstruct_budget_secs").and_then(|v| v.as_f64()) {
            s.reconstruct_budget_secs = rb as f32;
        }
        if let Some(pw) = val.get("reconstruct_prewarm").and_then(|v| v.as_bool()) {
            s.reconstruct_prewarm = pw;
        }
        if let Some(v) = val
            .get("reconstruct_ms_per_tile_dat2")
            .and_then(|v| v.as_f64())
        {
            s.reconstruct_ms_per_tile_dat2 = v as f32;
        }
        if let Some(v) = val
            .get("reconstruct_ms_per_tile_plksr")
            .and_then(|v| v.as_f64())
        {
            s.reconstruct_ms_per_tile_plksr = v as f32;
        }
        if let Some(v) = val
            .get("reconstruct_ms_per_tile_ultrasharp")
            .and_then(|v| v.as_f64())
        {
            s.reconstruct_ms_per_tile_ultrasharp = v as f32;
        }
        if let Some(v) = val
            .get("reconstruct_ms_per_tile_pisa")
            .and_then(|v| v.as_f64())
        {
            s.reconstruct_ms_per_tile_pisa = v as f32;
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
        if let Some(sk) = val.get("skip_delete_confirm").and_then(|v| v.as_bool()) {
            s.skip_delete_confirm = sk;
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
        assert_eq!(def.upscale_mode, UpscaleMode::Off);
        assert!((def.gpu_sharpness - 0.60).abs() < 1e-6);
        assert_eq!(def.ai_model, AiModelId::ClearReality4x);
        assert!((def.ai_zoom_threshold - 1.5).abs() < 1e-6);
        assert_eq!(def.video_enhance_mode, VideoEnhanceMode::Off);
        assert!((def.video_restore_strength - 0.65).abs() < 1e-6);
        assert_eq!(def.video_ai_model, AiModelId::Span2xFast);
        assert_eq!(def.reconstruct_mode, ReconstructMode::Auto);
        assert!((def.reconstruct_budget_secs - 4.0).abs() < 1e-6);
        assert!(def.reconstruct_prewarm);
        assert_eq!(def.scrub_density, StoryboardDensity::Standard);
        assert!(!def.scrub_disk_cache);
        assert!(def.scrub_live_canvas);
        assert!(!def.skip_delete_confirm);

        let custom = AppSettings {
            upscale_mode: UpscaleMode::AiSuperRes,
            gpu_sharpness: 0.85,
            ai_model: AiModelId::UltraSharpV2_4x,
            ai_zoom_threshold: 2.25,
            video_enhance_mode: VideoEnhanceMode::AiRealtime,
            video_restore_strength: 0.80,
            video_ai_model: AiModelId::NomosCompact2x,
            reconstruct_mode: ReconstructMode::Quality,
            reconstruct_budget_secs: 6.5,
            reconstruct_prewarm: false,
            reconstruct_ms_per_tile_dat2: 395.5,
            reconstruct_ms_per_tile_plksr: 92.0,
            reconstruct_ms_per_tile_ultrasharp: 410.0,
            reconstruct_ms_per_tile_pisa: 79.5,
            scrub_density: StoryboardDensity::Dense,
            scrub_disk_cache: true,
            scrub_live_canvas: false,
            skip_delete_confirm: true,
        };
        let parsed = AppSettings::from_json_str(&custom.to_json_string());
        assert_eq!(parsed, custom);
    }

    #[test]
    fn legacy_json_preserves_new_defaults() {
        let legacy = r#"{"upscale_mode":"off","gpu_sharpness":0.6,"ai_model":"clear_reality_4x","ai_zoom_threshold":1.5,"video_enhance_mode":"off","video_restore_strength":0.65,"video_ai_model":"span_2x_fast"}"#;
        let parsed = AppSettings::from_json_str(legacy);
        assert_eq!(parsed, AppSettings::default());
    }

    #[test]
    fn clamps_and_handles_corrupt_json() {
        let parsed = AppSettings::from_json_str(
            r#"{"upscale_mode":"unknown","gpu_sharpness":9.5,"ai_model":"realesr_general_4x","ai_zoom_threshold":0.2,"video_enhance_mode":"bogus","video_restore_strength":-1.0,"video_ai_model":"superscale_span_1x","reconstruct_budget_secs":99.0}"#,
        );
        assert_eq!(parsed.upscale_mode, UpscaleMode::Off);
        assert!((parsed.gpu_sharpness - 1.0).abs() < 1e-6);
        assert_eq!(parsed.ai_model, AiModelId::RealEsrGeneral4x);
        assert!((parsed.ai_zoom_threshold - 1.25).abs() < 1e-6);
        assert_eq!(parsed.video_enhance_mode, VideoEnhanceMode::Off);
        assert!(parsed.video_restore_strength.abs() < 1e-6);
        assert_eq!(parsed.video_ai_model, AiModelId::SuperScaleSpan1x);
        assert!((parsed.reconstruct_budget_secs - 8.0).abs() < 1e-6);

        let nan_sanitized = AppSettings {
            gpu_sharpness: f32::NAN,
            ai_zoom_threshold: f32::INFINITY,
            video_restore_strength: f32::NEG_INFINITY,
            reconstruct_budget_secs: f32::NAN,
            ..Default::default()
        }
        .sanitized();
        assert!((nan_sanitized.gpu_sharpness - 0.60).abs() < 1e-6);
        assert!((nan_sanitized.ai_zoom_threshold - 1.5).abs() < 1e-6);
        assert!((nan_sanitized.video_restore_strength - 0.65).abs() < 1e-6);
        assert!((nan_sanitized.reconstruct_budget_secs - 4.0).abs() < 1e-6);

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
            upscale_mode: UpscaleMode::GpuSmart,
            gpu_sharpness: 0.42,
            ai_model: AiModelId::RealEsrGeneral4x,
            ai_zoom_threshold: 3.0,
            video_enhance_mode: VideoEnhanceMode::GpuRestore,
            video_restore_strength: 0.55,
            video_ai_model: AiModelId::ClearReality4x,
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
