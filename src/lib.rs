//! WinX：Windows 顶部灵动岛（纯 Rust / Win32 / Direct2D）。
//!
//! 界面**不使用 Tauri / WebView**：
//! 在独立 UI 线程创建 Win32 顶部置顶分层窗口（灵动岛），
//! 用 Direct2D + DirectWrite 原生渲染，经 `UpdateLayeredWindow` 逐像素透明合成，
//! 不占任务栏、不抢前台焦点，适配 Per-Monitor DPI 与多显示器顶部居中。
//! release 构建以 GUI 模式运行；debug 构建附带终端调试控制台。
//! 可选的「快捷刷抖音」窗口按需使用系统 WebView2 运行时加载抖音网页。

mod native;
pub mod settings;
mod theme;
pub mod toast_api;

#[cfg(target_os = "windows")]
mod console;

#[cfg(target_os = "windows")]
pub use native::render_all_previews;
pub use native::{
    open_quick_douyin_window, set_webview_data_dir, NativeWindow, VolumeState, WinxToastController,
};
pub use theme::{refresh_system_theme, set_theme_mode};

fn apply_settings_to_window(window: &native::NativeWindow, settings: settings::WinxSettings) {
    window.set_lyrics_display_mode(settings.lyrics_display);
    window.set_display_settings(settings.hide_on_fullscreen, settings.monitor);
    window.set_lyric_offset_ms(settings.lyric_offset_ms);
    window.set_quick_douyin(settings.quick_douyin);
    window.set_show_audio_spectrum(settings.show_audio_spectrum);
    window.set_theme_mode(settings.theme_mode);
    window.set_auto_avoid(settings.auto_avoid);
    window.set_avoid_sensitivity(settings.avoid_sensitivity);
    if let Err(error) = window.set_auto_start(settings.auto_start) {
        eprintln!("[winx] 同步开机自启动设置失败：{error}");
    }
}

/// 启动 WinX 灵动岛与终端调试控制台（debug 构建使用）。
///
/// 打开贴顶灵动岛并进入交互式控制台，可切换展开/收起、明暗主题、SMTC/模拟媒体源与
/// Toast 演示数据。右键点击灵动岛打开独立设置面板；输入 `quit`（或管道输入结束）时
/// 关闭所有窗口并退出。
pub fn run_standalone() -> std::result::Result<(), String> {
    if !native::acquire_single_instance() {
        return Err("WinX 已在运行（单实例保护）".to_string());
    }
    #[cfg(target_os = "windows")]
    {
        crate::console::run_console()
    }
    #[cfg(not(target_os = "windows"))]
    {
        run_standalone_gui(false)
    }
}

/// 以 GUI 模式启动 WinX（release 构建使用，无控制台窗口）。
///
/// 打开贴顶灵动岛并加载 `%APPDATA%\WinX\settings.json`；
/// 首次运行或指定 `--settings` 时同时打开原生独立设置面板。右键灵动岛可随时重新打开设置面板，
/// 面板的“退出 WinX”按钮结束本进程。
pub fn run_standalone_gui(open_settings: bool) -> std::result::Result<(), String> {
    if !native::acquire_single_instance() {
        return Err("WinX 已在运行（单实例保护）".to_string());
    }
    #[cfg(target_os = "windows")]
    {
        crate::theme::refresh_system_theme();
        let data_dir = settings::standalone_data_dir();
        let first_run = !settings::exists(&data_dir);
        let window = native::NativeWindow::new();
        window.set_settings_dir(data_dir.clone());
        window.set_standalone_mode(true);
        let settings = settings::load(&data_dir);
        apply_settings_to_window(&window, settings);
        window.open()?;
        if open_settings || first_run {
            if let Err(error) = window.open_settings_panel() {
                eprintln!("[winx] 打开设置面板失败：{error}");
            }
        }
        let mut last_theme_poll = std::time::Instant::now();
        while !window.exit_requested() {
            if last_theme_poll.elapsed() >= std::time::Duration::from_secs(2) {
                refresh_system_theme();
                window.refresh_theme();
                last_theme_poll = std::time::Instant::now();
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        window.shutdown();
        Ok(())
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = open_settings;
        refresh_system_theme();
        let window = native::NativeWindow::new();
        window.open()?;
        let mut last_theme_poll = std::time::Instant::now();
        while window.is_open() {
            if last_theme_poll.elapsed() >= std::time::Duration::from_secs(2) {
                refresh_system_theme();
                last_theme_poll = std::time::Instant::now();
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        window.shutdown();
        Ok(())
    }
}

/// 离屏渲染预览（仅用于测试 / 设计校验，不会弹出窗口）。
#[cfg(target_os = "windows")]
pub fn render_preview_png(
    path: &std::path::Path,
    mode: &str,
    scale: f32,
) -> std::result::Result<(), String> {
    native::render_preview_png(path, mode, scale)
}

#[cfg(not(target_os = "windows"))]
pub fn render_preview_png(
    _path: &std::path::Path,
    _mode: &str,
    _scale: f32,
) -> std::result::Result<(), String> {
    Err("WinX 仅支持 Windows".to_string())
}
