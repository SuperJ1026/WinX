//! Windows 平台/桌面集成：托盘、全屏检测、开机自启、单实例与快捷抖音窗口。

pub(super) mod autostart;
#[cfg(target_os = "windows")]
pub(super) mod display;
#[cfg(target_os = "windows")]
pub(super) mod douyin_script;
#[cfg(target_os = "windows")]
pub(super) mod douyin_window;
#[cfg(target_os = "windows")]
pub(super) mod instance;
#[cfg(target_os = "windows")]
pub(super) mod tray;
