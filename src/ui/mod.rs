//! Modular UI components for `fuwMediaReproducer`.

pub mod empty_state;
pub mod filmstrip;
pub mod gallery;
pub mod hud;
pub mod info_drawer;
pub mod seek_bar;
pub mod settings;
pub mod toasts;
pub mod top_bar;
pub mod widgets;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViewMode {
    Viewer,
    Gallery,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SettingsTab {
    #[default]
    General,
    PlaybackScrub,
    ImageEnhance,
    VideoEnhance,
    AiReconstruct,
    Models,
    Shortcuts,
    Privacy,
}

impl SettingsTab {
    pub const ALL: [SettingsTab; 8] = [
        SettingsTab::General,
        SettingsTab::PlaybackScrub,
        SettingsTab::ImageEnhance,
        SettingsTab::VideoEnhance,
        SettingsTab::AiReconstruct,
        SettingsTab::Models,
        SettingsTab::Shortcuts,
        SettingsTab::Privacy,
    ];

    pub fn index(self) -> usize {
        match self {
            SettingsTab::General => 0,
            SettingsTab::PlaybackScrub => 1,
            SettingsTab::ImageEnhance => 2,
            SettingsTab::VideoEnhance => 3,
            SettingsTab::AiReconstruct => 4,
            SettingsTab::Models => 5,
            SettingsTab::Shortcuts => 6,
            SettingsTab::Privacy => 7,
        }
    }
}
