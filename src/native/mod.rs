#[cfg(target_os = "windows")]
mod app;
#[cfg(target_os = "windows")]
mod lyrics;
#[cfg(target_os = "windows")]
mod media;
#[cfg(target_os = "windows")]
mod platform;
#[cfg(target_os = "windows")]
mod settings_panel;
#[cfg(target_os = "windows")]
mod snapshot;
#[cfg(target_os = "windows")]
mod support;
#[cfg(target_os = "windows")]
mod toast;
#[cfg(target_os = "windows")]
mod ui;

/// 当前音乐播放应用在系统音量合成器中的独立音量状态（0..=100 百分比 + 静音标记）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VolumeState {
    /// 当前媒体应用是否存在可调节的音频会话。
    pub available: bool,
    /// 当前音乐应用的会话主音量百分比 0..=100。
    pub percent: u8,
    /// 是否静音。
    pub muted: bool,
}

#[cfg(target_os = "windows")]
pub use app::NativeWindow;
#[cfg(target_os = "windows")]
pub use media::MediaCommand;
#[cfg(target_os = "windows")]
pub use platform::douyin_window::{open_quick_douyin_window, set_webview_data_dir};
#[cfg(target_os = "windows")]
pub use snapshot::render_all_previews;
#[cfg(target_os = "windows")]
pub use toast::WinxToastController;

/// 单实例保护：已有 WinX 实例运行时返回 `false`。
pub fn acquire_single_instance() -> bool {
    #[cfg(target_os = "windows")]
    {
        platform::instance::acquire_single_instance()
    }
    #[cfg(not(target_os = "windows"))]
    {
        true
    }
}

#[cfg(target_os = "windows")]
pub fn render_preview_png(path: &std::path::Path, mode: &str, scale: f32) -> Result<(), String> {
    if mode == "toast" || mode == "toast-light" {
        return snapshot::render_toast_preview_png(path, scale, mode == "toast-light");
    }
    if mode == "settings" || mode == "settings-light" {
        return settings_panel::render_preview_png(path, scale, mode == "settings-light");
    }
    snapshot::render_preview_png(path, mode, scale)
}

#[cfg(not(target_os = "windows"))]
pub fn open_quick_douyin_window() -> Result<(), String> {
    Err("WinX 快捷抖音窗口仅支持 Windows".to_string())
}

#[cfg(not(target_os = "windows"))]
pub fn set_webview_data_dir(_dir: std::path::PathBuf) {}

#[cfg(not(target_os = "windows"))]
pub struct NativeWindow;

#[cfg(not(target_os = "windows"))]
impl NativeWindow {
    pub fn new() -> Self {
        Self
    }

    pub fn open(&self) -> Result<(), String> {
        Err("WinX 仅支持 Windows".to_string())
    }

    pub fn close(&self) -> Result<(), String> {
        Ok(())
    }

    pub fn is_open(&self) -> bool {
        false
    }

    pub fn volume_state(&self) -> VolumeState {
        VolumeState::default()
    }

    pub fn set_volume_percent(&self, _percent: u8) -> bool {
        false
    }

    pub fn adjust_volume(&self, _delta: i16) -> bool {
        false
    }

    pub fn toggle_mute(&self) -> bool {
        false
    }

    pub fn lyrics_display_mode(&self) -> crate::settings::LyricsDisplayMode {
        crate::settings::LyricsDisplayMode::Island
    }

    pub fn set_lyrics_display_mode(&self, _mode: crate::settings::LyricsDisplayMode) {}

    pub fn quick_douyin_enabled(&self) -> bool {
        false
    }

    pub fn set_quick_douyin(&self, _enabled: bool) {}

    pub fn set_show_audio_spectrum(&self, _enabled: bool) {}

    pub fn set_display_settings(
        &self,
        _hide_on_fullscreen: bool,
        _monitor: crate::settings::MonitorChoice,
    ) {
    }

    pub fn set_lyric_offset_ms(&self, _offset_ms: i64) {}

    pub fn set_settings_dir(&self, _dir: std::path::PathBuf) {}

    pub fn open_settings_panel(&self) -> Result<(), String> {
        Err("WinX 设置面板仅支持 Windows".to_string())
    }

    pub fn set_standalone_mode(&self, _enabled: bool) {}

    pub fn exit_requested(&self) -> bool {
        false
    }

    pub fn shutdown(&self) {}
}

#[cfg(not(target_os = "windows"))]
pub struct WinxToastController;

#[cfg(not(target_os = "windows"))]
impl WinxToastController {
    pub fn start<F>(_callback: F) -> Result<Self, String>
    where
        F: Fn(crate::toast_api::WinxToastEvent) + Send + Sync + 'static,
    {
        Err("WinX Toast 仅支持 Windows".to_string())
    }

    pub fn set_items(
        &self,
        _items: Vec<crate::toast_api::WinxToastItem>,
        _anchor: crate::toast_api::WinxToastAnchor,
    ) {
    }

    pub fn pointer_over(&self) -> bool {
        false
    }

    pub fn hide_immediately(&self) {}

    pub fn shutdown(&self) {}
}

#[cfg(not(target_os = "windows"))]
pub fn render_preview_png(_path: &std::path::Path, _mode: &str, _scale: f32) -> Result<(), String> {
    Err("WinX 仅支持 Windows".to_string())
}
