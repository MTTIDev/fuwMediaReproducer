//! Modular UI components for `fuwMediaReproducer`.

pub mod empty_state;
pub mod filmstrip;
pub mod gallery;
pub mod hud;
pub mod info_drawer;
pub mod seek_bar;
pub mod settings;
pub mod setup_modal;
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
    VideoEnhance,
    Shortcuts,
    Privacy,
}

impl SettingsTab {
    pub const ALL: [SettingsTab; 5] = [
        SettingsTab::General,
        SettingsTab::PlaybackScrub,
        SettingsTab::VideoEnhance,
        SettingsTab::Shortcuts,
        SettingsTab::Privacy,
    ];

    pub fn index(self) -> usize {
        match self {
            SettingsTab::General => 0,
            SettingsTab::PlaybackScrub => 1,
            SettingsTab::VideoEnhance => 2,
            SettingsTab::Shortcuts => 3,
            SettingsTab::Privacy => 4,
        }
    }
}
