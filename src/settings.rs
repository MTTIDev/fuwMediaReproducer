//! Persistent user settings for zoom upscaling, model choice, and thresholds.

use std::path::{Path, PathBuf};

/// Zoom upscaling strategy used when magnifying media above 100%.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum UpscaleMode {
    /// Option 1 (default): real-time GPU FSR 1.0 EASU + RCAS shader.
    #[default]
    GpuSmart,
    /// Option 2: local ONNX 4x AI super-resolution on zoomed regions.
    AiSuperRes,
}

impl UpscaleMode {
    fn as_str(self) -> &'static str {
        match self {
            UpscaleMode::GpuSmart => "gpu_smart",
            UpscaleMode::AiSuperRes => "ai_super_res",
        }
    }

    fn from_str_lossy(s: &str) -> Self {
        match s {
            "ai_super_res" => UpscaleMode::AiSuperRes,
            _ => UpscaleMode::GpuSmart,
        }
    }
}

/// Selectable local ONNX 4x super-resolution models.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum AiModelId {
    #[default]
    ClearReality4x,
    RealEsrGeneral4x,
    UltraSharpV2_4x,
}

impl AiModelId {
    pub const ALL: [AiModelId; 3] = [
        AiModelId::ClearReality4x,
        AiModelId::RealEsrGeneral4x,
        AiModelId::UltraSharpV2_4x,
    ];

    fn as_str(self) -> &'static str {
        match self {
            AiModelId::ClearReality4x => "clear_reality_4x",
            AiModelId::RealEsrGeneral4x => "realesr_general_4x",
            AiModelId::UltraSharpV2_4x => "ultrasharp_v2_4x",
        }
    }

    fn from_str_lossy(s: &str) -> Self {
        match s {
            "realesr_general_4x" => AiModelId::RealEsrGeneral4x,
            "ultrasharp_v2_4x" => AiModelId::UltraSharpV2_4x,
            _ => AiModelId::ClearReality4x,
        }
    }
}

/// Application settings persisted locally as JSON (never synced to any server).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AppSettings {
    pub upscale_mode: UpscaleMode,
    pub gpu_sharpness: f32,
    pub ai_model: AiModelId,
    pub ai_zoom_threshold: f32,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            upscale_mode: UpscaleMode::GpuSmart,
            gpu_sharpness: 0.60,
            ai_model: AiModelId::ClearReality4x,
            ai_zoom_threshold: 1.5,
        }
    }
}

impl AppSettings {
    /// Clamps numeric settings to valid bounds and replaces non-finite values with defaults.
    pub fn sanitized(mut self) -> Self {
        let def = Self::default();
        self.gpu_sharpness = if self.gpu_sharpness.is_finite() {
            self.gpu_sharpness.clamp(0.0, 1.0)
        } else {
            def.gpu_sharpness
        };
        self.ai_zoom_threshold = if self.ai_zoom_threshold.is_finite() {
            self.ai_zoom_threshold.clamp(1.25, 4.0)
        } else {
            def.ai_zoom_threshold
        };
        self
    }

    pub fn to_json_string(&self) -> String {
        let s = self.sanitized();
        let val = serde_json::json!({
            "upscale_mode": s.upscale_mode.as_str(),
            "gpu_sharpness": s.gpu_sharpness,
            "ai_model": s.ai_model.as_str(),
            "ai_zoom_threshold": s.ai_zoom_threshold,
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
            s.ai_model = AiModelId::from_str_lossy(model);
        }
        if let Some(th) = val.get("ai_zoom_threshold").and_then(|v| v.as_f64()) {
            s.ai_zoom_threshold = th as f32;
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
        assert_eq!(def.upscale_mode, UpscaleMode::GpuSmart);
        assert!((def.gpu_sharpness - 0.60).abs() < 1e-6);
        assert_eq!(def.ai_model, AiModelId::ClearReality4x);
        assert!((def.ai_zoom_threshold - 1.5).abs() < 1e-6);

        let custom = AppSettings {
            upscale_mode: UpscaleMode::AiSuperRes,
            gpu_sharpness: 0.85,
            ai_model: AiModelId::UltraSharpV2_4x,
            ai_zoom_threshold: 2.25,
        };
        let parsed = AppSettings::from_json_str(&custom.to_json_string());
        assert_eq!(parsed.upscale_mode, UpscaleMode::AiSuperRes);
        assert!((parsed.gpu_sharpness - 0.85).abs() < 1e-6);
        assert_eq!(parsed.ai_model, AiModelId::UltraSharpV2_4x);
        assert!((parsed.ai_zoom_threshold - 2.25).abs() < 1e-6);
    }

    #[test]
    fn clamps_and_handles_corrupt_json() {
        let parsed = AppSettings::from_json_str(
            r#"{"upscale_mode":"unknown","gpu_sharpness":9.5,"ai_model":"realesr_general_4x","ai_zoom_threshold":0.2}"#,
        );
        assert_eq!(parsed.upscale_mode, UpscaleMode::GpuSmart);
        assert!((parsed.gpu_sharpness - 1.0).abs() < 1e-6);
        assert_eq!(parsed.ai_model, AiModelId::RealEsrGeneral4x);
        assert!((parsed.ai_zoom_threshold - 1.25).abs() < 1e-6);

        let nan_sanitized = AppSettings {
            gpu_sharpness: f32::NAN,
            ai_zoom_threshold: f32::INFINITY,
            ..Default::default()
        }
        .sanitized();
        assert!((nan_sanitized.gpu_sharpness - 0.60).abs() < 1e-6);
        assert!((nan_sanitized.ai_zoom_threshold - 1.5).abs() < 1e-6);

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
            upscale_mode: UpscaleMode::AiSuperRes,
            gpu_sharpness: 0.42,
            ai_model: AiModelId::RealEsrGeneral4x,
            ai_zoom_threshold: 3.0,
        };
        s.save_to(&path);
        let loaded = AppSettings::load_from(&path);
        assert_eq!(loaded.upscale_mode, s.upscale_mode);
        assert!((loaded.gpu_sharpness - s.gpu_sharpness).abs() < 1e-5);
        assert_eq!(loaded.ai_model, s.ai_model);
        assert!((loaded.ai_zoom_threshold - s.ai_zoom_threshold).abs() < 1e-5);

        if let Some(dir) = path.parent() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}
