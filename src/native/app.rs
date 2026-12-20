//! WinX 灵动岛控制器：使用 winx-ui 分层窗口框架托管 UI 线程、渲染与输入。
//!
//! 应用只提供灵动岛的业务界面与交互状态：贴顶胶囊形态、双弹簧错频动画、
//! SMTC 媒体快照轮询与点击外部/Esc 收起逻辑；窗口创建、vsync 帧循环、
//! Per-Monitor DPI、分层合成与鼠标捕获/离开追踪都在 winx-ui 中完成。

use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicIsize, AtomicU32, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};

use windows::Win32::Foundation::{HWND, POINT};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, RegisterHotKey, UnregisterHotKey, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT,
    VK_ESCAPE, VK_LBUTTON, VK_Q,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetCursorPos, WM_APP, WM_CONTEXTMENU, WM_HOTKEY, WM_LBUTTONUP, WM_RBUTTONUP,
};

use winx_ui::{cursor_monitor_info, Gfx, LayeredApp, LayeredWindow, WindowEnv, WindowSpec};

use super::display;
use super::lyrics_overlay::LyricsOverlay;
use super::media;
use super::settings_panel::SettingsPanelHost;
use super::tray::{self, TrayIcon};
use super::ui::{
    UiState, AVOID_SLIVER_H, CANVAS_H as ISLAND_CANVAS_H, CANVAS_W as ISLAND_CANVAS_W,
};
use crate::settings::{
    AvoidSensitivity, LyricsDisplayMode, MonitorChoice, ThemeChoice, LYRIC_OFFSET_MAX_MS,
    LYRIC_OFFSET_MIN_MS,
};

const CLASS_NAME: &str = "WinXIslandWindow";
const WINDOW_TITLE: &str = "WinX 灵动岛";
const TIMER_POLL_ID: usize = 2;
const TIMER_CLOCK_ID: usize = 3;
const TIMER_MEDIA_ID: usize = 4;
/// 媒体动画定时器：约 30fps 推进真实音频频谱、播放进度与歌词行（WM_TIMER 精度约 10–16ms）。
const TIMER_MEDIA_INTERVAL: u32 = 33;
const TIMER_FULLSCREEN_ID: usize = 5;
const TIMER_FULLSCREEN_INTERVAL: u32 = 500;
/// 隐藏后仅用于检测屏幕顶部中央“热区”悬停唤出的轻量定时器。
const TIMER_REVEAL_ID: usize = 6;
const TIMER_REVEAL_INTERVAL: u32 = 90;
const HOTKEY_TOGGLE_ID: i32 = 0x5758;
/// 顶部中央热区：宽 220 DIP、高 6 DIP，连续命中 2 次（约 180ms）后唤出。
const HOT_ZONE_WIDTH_DIP: f32 = 220.0;
const HOT_ZONE_HEIGHT_DIP: f32 = 6.0;
const HOT_ZONE_DWELL_TICKS: u8 = 2;
/// 鼠标进入极小贴顶边界后，累计向上移动达到该距离（DIP）才向下正常显示。
const AVOID_REVEAL_UP_DIP: f32 = 2.0;
pub(super) const WM_APP_SHOW: u32 = WM_APP + 1;
pub(super) const WM_APP_HIDE: u32 = WM_APP + 2;
const WM_APP_SET_EXPANDED: u32 = WM_APP + 5;
pub(super) const WM_APP_THEME_REFRESH: u32 = WM_APP + 6;
pub(super) const WM_APP_LYRICS_MODE: u32 = WM_APP + 7;
pub(super) const WM_APP_DISPLAY_SETTINGS: u32 = WM_APP + 8;
pub(super) const WM_APP_LYRIC_OFFSET: u32 = WM_APP + 9;
pub(super) const WM_APP_AUDIO_SPECTRUM: u32 = WM_APP + 10;
/// 贴紧工作区顶部（灵动岛从屏幕顶边“长出来”，不是悬浮卡片）。
const TOP_MARGIN: f32 = 0.0;

/// 灵动岛控制器：可以在任意线程调用 `open` / `close` 以及调试控制方法。
pub struct NativeWindow {
    window: Mutex<Option<LayeredWindow>>,
    open: Arc<AtomicBool>,
    expanded: Arc<AtomicBool>,
    media: Arc<Mutex<Option<Arc<media::MediaController>>>>,
    mock_media: Arc<AtomicBool>,
    lyrics_display: Arc<AtomicU8>,
    hide_on_fullscreen: Arc<AtomicBool>,
    monitor: Arc<AtomicU8>,
    lyric_offset_ms: Arc<AtomicI32>,
    quick_douyin: Arc<AtomicBool>,
    show_audio_spectrum: Arc<AtomicBool>,
    theme_mode: Arc<AtomicU8>,
    auto_start: Arc<AtomicBool>,
    auto_avoid: Arc<AtomicBool>,
    avoid_sensitivity: Arc<AtomicU8>,
    island_hwnd: Arc<AtomicIsize>,
    exit_requested: Arc<AtomicBool>,
    standalone: Arc<AtomicBool>,
    settings_panel: SettingsPanelHost,
}

impl Default for NativeWindow {
    fn default() -> Self {
        Self::new()
    }
}

impl NativeWindow {
    pub fn new() -> Self {
        let open = Arc::new(AtomicBool::new(false));
        let lyrics_display = Arc::new(AtomicU8::new(LyricsDisplayMode::default().to_u8()));
        let hide_on_fullscreen = Arc::new(AtomicBool::new(true));
        let monitor = Arc::new(AtomicU8::new(MonitorChoice::default().to_u8()));
        let lyric_offset_ms = Arc::new(AtomicI32::new(0));
        let quick_douyin = Arc::new(AtomicBool::new(false));
        let show_audio_spectrum = Arc::new(AtomicBool::new(true));
        let theme_mode = Arc::new(AtomicU8::new(ThemeChoice::default().to_u8()));
        let auto_start = Arc::new(AtomicBool::new(false));
        let auto_avoid = Arc::new(AtomicBool::new(true));
        let avoid_sensitivity = Arc::new(AtomicU8::new(AvoidSensitivity::default().to_u8()));
        let island_hwnd = Arc::new(AtomicIsize::new(0));
        let exit_requested = Arc::new(AtomicBool::new(false));
        let standalone = Arc::new(AtomicBool::new(false));
        let settings_panel = SettingsPanelHost::new(
            Arc::clone(&lyrics_display),
            Arc::clone(&hide_on_fullscreen),
            Arc::clone(&monitor),
            Arc::clone(&lyric_offset_ms),
            Arc::clone(&quick_douyin),
            Arc::clone(&show_audio_spectrum),
            Arc::clone(&theme_mode),
            Arc::clone(&auto_start),
            Arc::clone(&auto_avoid),
            Arc::clone(&avoid_sensitivity),
            Arc::clone(&island_hwnd),
            Arc::clone(&open),
            crate::settings::standalone_data_dir(),
            Arc::clone(&exit_requested),
        );
        Self {
            window: Mutex::new(None),
            open,
            expanded: Arc::new(AtomicBool::new(false)),
            media: Arc::new(Mutex::new(None)),
            mock_media: Arc::new(AtomicBool::new(false)),
            lyrics_display,
            hide_on_fullscreen,
            monitor,
            lyric_offset_ms,
            quick_douyin,
            show_audio_spectrum,
            theme_mode,
            auto_start,
            auto_avoid,
            avoid_sensitivity,
            island_hwnd,
            exit_requested,
            standalone,
            settings_panel,
        }
    }

    pub fn open(&self) -> Result<(), String> {
        self.open_internal(false)
    }

    fn open_internal(&self, expand: bool) -> Result<(), String> {
        let mut guard = self
            .window
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());

        if let Some(window) = guard.as_ref() {
            if window.post(WM_APP_SHOW, usize::from(expand), 0) {
                self.open.store(true, Ordering::SeqCst);
                if expand {
                    self.expanded.store(true, Ordering::SeqCst);
                }
                return Ok(());
            }
        }
        if let Some(old) = guard.take() {
            old.shutdown();
        }
        if let Ok(mut slot) = self.media.lock() {
            slot.take();
        }

        let open_flag = Arc::clone(&self.open);
        let expanded_flag = Arc::clone(&self.expanded);
        let app_slot = Arc::clone(&self.media);
        let mock_media = self.mock_media.load(Ordering::SeqCst);
        let lyrics_display = Arc::clone(&self.lyrics_display);
        let hide_on_fullscreen = Arc::clone(&self.hide_on_fullscreen);
        let monitor = Arc::clone(&self.monitor);
        let lyric_offset_ms = Arc::clone(&self.lyric_offset_ms);
        let quick_douyin = Arc::clone(&self.quick_douyin);
        let show_audio_spectrum = Arc::clone(&self.show_audio_spectrum);
        let auto_avoid = Arc::clone(&self.auto_avoid);
        let avoid_sensitivity = Arc::clone(&self.avoid_sensitivity);
        let island_hwnd = Arc::clone(&self.island_hwnd);
        let settings_panel = self.settings_panel.clone();
        let standalone = self.standalone.load(Ordering::SeqCst);
        let exit_requested = Arc::clone(&self.exit_requested);
        let window = LayeredWindow::spawn("winx-island-ui", island_spec(), move |init| {
            island_hwnd.store(init.hwnd, Ordering::SeqCst);
            let media = Arc::new(media::MediaController::start(init.hwnd));
            if mock_media {
                media.set_mock(true);
            }
            if let Ok(mut slot) = app_slot.lock() {
                *slot = Some(Arc::clone(&media));
            }
            Ok(IslandApp::new(
                open_flag,
                expanded_flag,
                media,
                lyrics_display,
                hide_on_fullscreen,
                monitor,
                lyric_offset_ms,
                quick_douyin,
                show_audio_spectrum,
                auto_avoid,
                avoid_sensitivity,
                settings_panel,
                init.hwnd,
                standalone,
                exit_requested,
            ))
        })
        .map_err(|error| format!("启动 WinX 灵动岛界面线程失败：{error}"))?;

        if !window.post(WM_APP_SHOW, usize::from(expand), 0) {
            window.shutdown();
            if let Ok(mut slot) = self.media.lock() {
                slot.take();
            }
            return Err("WinX 灵动岛界面线程已退出".to_string());
        }
        self.open.store(true, Ordering::SeqCst);
        self.expanded.store(expand, Ordering::SeqCst);
        *guard = Some(window);
        Ok(())
    }

    /// 以展开态打开（未打开时）或展开当前灵动岛。
    pub fn expand(&self) -> Result<(), String> {
        if self.is_open() {
            if self.set_expanded(true) {
                Ok(())
            } else {
                Err("WinX 灵动岛界面线程已退出".to_string())
            }
        } else {
            self.open_internal(true)
        }
    }

    /// 收起当前展开的灵动岛；未打开时返回 `false`。
    pub fn collapse(&self) -> bool {
        if self.is_open() {
            self.set_expanded(false)
        } else {
            false
        }
    }

    /// 切换展开/收起；未打开时打开为收起态。
    pub fn toggle_expanded(&self) -> Result<(), String> {
        if !self.is_open() {
            return self.open_internal(false);
        }
        let target = !self.expanded.load(Ordering::SeqCst);
        if self.set_expanded(target) {
            Ok(())
        } else {
            Err("WinX 灵动岛界面线程已退出".to_string())
        }
    }

    fn set_expanded(&self, expanded: bool) -> bool {
        let guard = self
            .window
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(window) = guard.as_ref() else {
            return false;
        };
        if window.post(WM_APP_SET_EXPANDED, usize::from(expanded), 0) {
            self.expanded.store(expanded, Ordering::SeqCst);
            true
        } else {
            false
        }
    }

    pub fn close(&self) -> Result<(), String> {
        let guard = self
            .window
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(window) = guard.as_ref() {
            window.post(WM_APP_HIDE, 0, 0);
        }
        self.open.store(false, Ordering::SeqCst);
        self.expanded.store(false, Ordering::SeqCst);
        Ok(())
    }

    pub fn is_open(&self) -> bool {
        self.open.load(Ordering::SeqCst)
    }

    pub fn is_expanded(&self) -> bool {
        self.open.load(Ordering::SeqCst) && self.expanded.load(Ordering::SeqCst)
    }

    /// 向当前媒体工作线程发送播放命令；灵动岛界面线程未启动时返回 `false`。
    pub fn media_command(&self, command: media::MediaCommand) -> bool {
        let controller = self
            .media
            .lock()
            .ok()
            .and_then(|guard| guard.as_ref().map(Arc::clone));
        if let Some(controller) = controller {
            controller.send(command);
            true
        } else {
            false
        }
    }

    /// 切换内置模拟媒体源（不依赖 SMTC）；若界面已启动会立即生效，否则在下次打开时应用。
    pub fn set_mock_media(&self, enabled: bool) {
        self.mock_media.store(enabled, Ordering::SeqCst);
        let controller = self
            .media
            .lock()
            .ok()
            .and_then(|guard| guard.as_ref().map(Arc::clone));
        if let Some(controller) = controller {
            controller.set_mock(enabled);
        }
    }

    pub fn is_mock_media(&self) -> bool {
        self.mock_media.load(Ordering::SeqCst)
    }

    /// 当前歌词显示位置（灵动岛内 / 独立顶层歌词胶囊）。
    pub fn lyrics_display_mode(&self) -> LyricsDisplayMode {
        LyricsDisplayMode::from_u8(self.lyrics_display.load(Ordering::SeqCst))
    }

    /// 切换歌词显示位置；已打开的灵动岛会立即切换并重绘。
    pub fn set_lyrics_display_mode(&self, mode: LyricsDisplayMode) -> bool {
        let previous = self.lyrics_display.swap(mode.to_u8(), Ordering::SeqCst);
        let changed = previous != mode.to_u8();
        let guard = self
            .window
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(window) = guard.as_ref() {
            window.post(WM_APP_LYRICS_MODE, mode.to_u8() as usize, 0);
        }
        if changed {
            self.settings_panel.refresh();
        }
        changed
    }

    /// 在灵动岛内与独立顶层歌词胶囊之间切换，返回切换后的模式。
    pub fn toggle_lyrics_display_mode(&self) -> LyricsDisplayMode {
        let next = self.lyrics_display_mode().toggle();
        self.set_lyrics_display_mode(next);
        next
    }

    /// 当前全屏自动隐藏设置。
    pub fn hide_on_fullscreen(&self) -> bool {
        self.hide_on_fullscreen.load(Ordering::SeqCst)
    }

    /// 当前停靠显示器选择。
    pub fn monitor_choice(&self) -> MonitorChoice {
        MonitorChoice::from_u8(self.monitor.load(Ordering::SeqCst))
    }

    /// 更新全屏避让与停靠显示器设置；已打开的灵动岛会立即应用。
    pub fn set_display_settings(&self, hide_on_fullscreen: bool, monitor: MonitorChoice) -> bool {
        let previous_hide = self
            .hide_on_fullscreen
            .swap(hide_on_fullscreen, Ordering::SeqCst);
        let previous_monitor = self.monitor.swap(monitor.to_u8(), Ordering::SeqCst);
        let changed = previous_hide != hide_on_fullscreen || previous_monitor != monitor.to_u8();
        if changed {
            let guard = self
                .window
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some(window) = guard.as_ref() {
                window.post(WM_APP_DISPLAY_SETTINGS, 0, 0);
            }
            self.settings_panel.refresh();
        }
        changed
    }

    /// 当前歌词偏移校准（毫秒）。
    pub fn lyric_offset_ms(&self) -> i64 {
        self.lyric_offset_ms.load(Ordering::SeqCst) as i64
    }

    /// 设置歌词偏移校准（毫秒；正值提前、负值延后，自动夹到允许范围）。
    pub fn set_lyric_offset_ms(&self, offset_ms: i64) -> bool {
        let clamped = offset_ms.clamp(LYRIC_OFFSET_MIN_MS, LYRIC_OFFSET_MAX_MS) as i32;
        let previous = self.lyric_offset_ms.swap(clamped, Ordering::SeqCst);
        let changed = previous != clamped;
        let guard = self
            .window
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(window) = guard.as_ref() {
            window.post(WM_APP_LYRIC_OFFSET, 0, 0);
        }
        if changed {
            self.settings_panel.refresh();
        }
        changed
    }

    /// 快捷刷抖音开关是否开启（默认关闭）。
    pub fn quick_douyin_enabled(&self) -> bool {
        self.quick_douyin.load(Ordering::SeqCst)
    }

    /// 更新快捷刷抖音开关；关闭时同步关闭已打开的抖音快捷窗口。
    pub fn set_quick_douyin(&self, enabled: bool) -> bool {
        let previous = self.quick_douyin.swap(enabled, Ordering::SeqCst);
        let changed = previous != enabled;
        if !enabled {
            super::douyin_window::close_quick_douyin_window();
        }
        if changed {
            self.settings_panel.refresh();
        }
        changed
    }

    /// 设置持久化目录。
    pub fn set_settings_dir(&self, dir: PathBuf) {
        self.settings_panel.set_data_dir(dir);
    }

    /// 是否显示真实音频频谱（默认开启）。
    pub fn show_audio_spectrum_enabled(&self) -> bool {
        self.show_audio_spectrum.load(Ordering::SeqCst)
    }

    /// 开关真实音频频谱显示；已打开的灵动岛会立即同步并重绘。
    pub fn set_show_audio_spectrum(&self, enabled: bool) -> bool {
        let previous = self.show_audio_spectrum.swap(enabled, Ordering::SeqCst);
        let changed = previous != enabled;
        let guard = self
            .window
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(window) = guard.as_ref() {
            window.post(WM_APP_AUDIO_SPECTRUM, usize::from(enabled), 0);
        }
        if changed {
            self.settings_panel.refresh();
        }
        changed
    }

    /// 当前主题模式（跟随系统 / 浅色 / 深色）。
    pub fn theme_mode(&self) -> ThemeChoice {
        ThemeChoice::from_u8(self.theme_mode.load(Ordering::SeqCst))
    }

    /// 切换主题模式并立即刷新灵动岛、歌词层与设置面板。
    pub fn set_theme_mode(&self, mode: ThemeChoice) -> bool {
        let previous = self.theme_mode.swap(mode.to_u8(), Ordering::SeqCst);
        let changed = previous != mode.to_u8();
        crate::theme::set_theme_mode(mode.as_str());
        let guard = self
            .window
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(window) = guard.as_ref() {
            window.post(WM_APP_THEME_REFRESH, 0, 0);
        }
        if changed {
            self.settings_panel.refresh();
        }
        changed
    }

    /// 是否开启开机自动启动。
    pub fn auto_start_enabled(&self) -> bool {
        self.auto_start.load(Ordering::SeqCst)
    }

    /// 设置开机自启动（写入/移除当前用户 Run 注册表项）；返回是否发生变化。
    pub fn set_auto_start(&self, enabled: bool) -> Result<bool, String> {
        super::autostart::set_auto_start(enabled)?;
        let previous = self.auto_start.swap(enabled, Ordering::SeqCst);
        let changed = previous != enabled;
        if changed {
            self.settings_panel.refresh();
        }
        Ok(changed)
    }

    /// 是否开启鼠标靠近自动避让（默认开启）。
    pub fn auto_avoid_enabled(&self) -> bool {
        self.auto_avoid.load(Ordering::SeqCst)
    }

    /// 开关鼠标自动避让；已打开的灵动岛会在下一次指针轮询立即生效。
    pub fn set_auto_avoid(&self, enabled: bool) -> bool {
        let previous = self.auto_avoid.swap(enabled, Ordering::SeqCst);
        let changed = previous != enabled;
        if changed {
            self.settings_panel.refresh();
        }
        changed
    }

    /// 当前自动避让灵敏度（近 / 标准 / 远）。
    pub fn avoid_sensitivity(&self) -> AvoidSensitivity {
        AvoidSensitivity::from_u8(self.avoid_sensitivity.load(Ordering::SeqCst))
    }

    /// 设置自动避让灵敏度；返回是否发生变化。
    pub fn set_avoid_sensitivity(&self, sensitivity: AvoidSensitivity) -> bool {
        let previous = self
            .avoid_sensitivity
            .swap(sensitivity.to_u8(), Ordering::SeqCst);
        let changed = previous != sensitivity.to_u8();
        if changed {
            self.settings_panel.refresh();
        }
        changed
    }

    /// 打开（或重新显示）原生独立设置面板。
    pub fn open_settings_panel(&self) -> Result<(), String> {
        self.settings_panel.show()
    }

    /// 独立运行模式下允许设置面板显示“退出 WinX”按钮，并启用系统托盘图标。
    pub fn set_standalone_mode(&self, enabled: bool) {
        self.standalone.store(enabled, Ordering::SeqCst);
        self.settings_panel.set_standalone_mode(enabled);
    }

    /// 设置面板是否请求退出独立进程。
    pub fn exit_requested(&self) -> bool {
        self.exit_requested.load(Ordering::SeqCst)
    }

    /// 让已打开的灵动岛立即同步主题并重绘。
    pub fn refresh_theme(&self) -> bool {
        self.settings_panel.refresh();
        let guard = self
            .window
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard
            .as_ref()
            .map(|window| window.post(WM_APP_THEME_REFRESH, 0, 0))
            .unwrap_or(false)
    }

    pub fn shutdown(&self) {
        self.settings_panel.shutdown();
        super::douyin_window::close_quick_douyin_window();
        let window = {
            let mut guard = self
                .window
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            guard.take()
        };
        if let Some(window) = window {
            window.shutdown();
        }
        self.island_hwnd.store(0, Ordering::SeqCst);
        if let Ok(mut slot) = self.media.lock() {
            slot.take();
        }
        self.open.store(false, Ordering::SeqCst);
        self.expanded.store(false, Ordering::SeqCst);
    }
}

impl Drop for NativeWindow {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn island_spec() -> WindowSpec {
    WindowSpec {
        class_name: CLASS_NAME,
        title: WINDOW_TITLE,
        initial_canvas: (ISLAND_CANVAS_W, ISLAND_CANVAS_H),
        click_through: false,
    }
}

fn button_down(vk: u16) -> bool {
    unsafe { GetAsyncKeyState(vk as i32) < 0 }
}

fn register_toggle_hotkey(hwnd: isize) -> bool {
    let hwnd = HWND(hwnd as *mut c_void);
    let modifiers = MOD_CONTROL | MOD_ALT | MOD_NOREPEAT;
    unsafe { RegisterHotKey(Some(hwnd), HOTKEY_TOGGLE_ID, modifiers, VK_Q.0 as u32).is_ok() }
}

fn unregister_toggle_hotkey(hwnd: isize) {
    let hwnd = HWND(hwnd as *mut c_void);
    unsafe {
        let _ = UnregisterHotKey(Some(hwnd), HOTKEY_TOGGLE_ID);
    }
}

/// 判断光标是否位于指定显示器工作区顶部中央的隐形热区内。
fn in_top_hot_zone(work: winx_ui::WorkArea, scale: f32, cursor: (i32, i32)) -> bool {
    let work_w = (work.right - work.left).max(1);
    let center_x = work.left + work_w / 2;
    let half_width = ((HOT_ZONE_WIDTH_DIP * scale * 0.5).round() as i32).max(1);
    let height = ((HOT_ZONE_HEIGHT_DIP * scale).round() as i32).max(4);
    let dx = (cursor.0 - center_x).abs();
    dx <= half_width && cursor.1 >= work.top && cursor.1 < work.top + height
}

/// 自动避让状态机输出。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AvoidSignal {
    None,
    /// 鼠标初次靠近触发区：向上收缩只保留极小边界。
    Retract,
    /// 鼠标抵达极小边界且仍在向上移动：向下正常显示。
    Reveal,
    /// 鼠标离开触发区：恢复正常显示。
    Restore,
}

/// 自动避让光标状态机（纯逻辑，便于单测）。
#[derive(Default)]
struct AvoidTracker {
    last_cursor: Option<(i32, i32)>,
    in_zone: bool,
    /// 极小边界内累计的向上移动距离（物理像素，非向上时衰减）。
    up_travel: f32,
}

impl AvoidTracker {
    /// 重新布防：要求下一次先离开触发区再靠近，避免显示/收起/点击后立即误触发。
    fn reset_armed(&mut self) {
        self.last_cursor = None;
        self.in_zone = true;
        self.up_travel = 0.0;
    }

    fn step(
        &mut self,
        cursor: (i32, i32),
        in_zone: bool,
        in_sliver: bool,
        scale: f32,
        avoiding: bool,
    ) -> AvoidSignal {
        let dy = self
            .last_cursor
            .map(|(_, previous_y)| previous_y - cursor.1)
            .unwrap_or(0);
        if in_sliver {
            if dy > 0 {
                self.up_travel += dy as f32;
            } else {
                // 静止或下移：衰减之前的累计量，防止抖动误判为持续向上。
                self.up_travel = (self.up_travel - scale.max(0.5)).max(0.0);
            }
        } else {
            self.up_travel = 0.0;
        }

        let threshold = AVOID_REVEAL_UP_DIP * scale.max(0.5);
        let signal = if avoiding {
            if in_sliver && self.up_travel >= threshold {
                self.up_travel = 0.0;
                self.in_zone = in_zone;
                self.last_cursor = Some(cursor);
                return AvoidSignal::Reveal;
            }
            if !in_zone {
                self.up_travel = 0.0;
                self.in_zone = false;
                self.last_cursor = Some(cursor);
                return AvoidSignal::Restore;
            }
            AvoidSignal::None
        } else if in_zone && !self.in_zone {
            self.up_travel = 0.0;
            self.in_zone = true;
            self.last_cursor = Some(cursor);
            return AvoidSignal::Retract;
        } else {
            AvoidSignal::None
        };
        self.in_zone = in_zone;
        self.last_cursor = Some(cursor);
        signal
    }
}

fn cursor_in_avoid_zone(
    left: f32,
    top: f32,
    width: f32,
    height: f32,
    cursor: (i32, i32),
    scale: f32,
    sensitivity: AvoidSensitivity,
) -> bool {
    let x = cursor.0 as f32;
    let y = cursor.1 as f32;
    let margin_x = sensitivity.horizontal_margin_dip() * scale;
    let margin_bottom = sensitivity.bottom_margin_dip() * scale;
    x >= left - margin_x
        && x < left + width + margin_x
        && y >= top
        && y < top + height + margin_bottom
}

fn cursor_in_avoid_sliver(left: f32, top: f32, width: f32, cursor: (i32, i32), scale: f32) -> bool {
    let x = cursor.0 as f32;
    let y = cursor.1 as f32;
    x >= left && x < left + width && y >= top && y < top + AVOID_SLIVER_H * scale
}

struct IslandApp {
    ui: UiState,
    media: Arc<media::MediaController>,
    lyrics_overlay: Option<LyricsOverlay>,
    lyrics_display: Arc<AtomicU8>,
    hide_on_fullscreen: Arc<AtomicBool>,
    monitor: Arc<AtomicU8>,
    lyric_offset_ms: Arc<AtomicI32>,
    quick_douyin: Arc<AtomicBool>,
    show_audio_spectrum: Arc<AtomicBool>,
    auto_avoid: Arc<AtomicBool>,
    avoid_sensitivity: Arc<AtomicU8>,
    island_height: Arc<AtomicU32>,
    open_flag: Arc<AtomicBool>,
    expanded_flag: Arc<AtomicBool>,
    settings_panel: SettingsPanelHost,
    tray: Option<TrayIcon>,
    exit_requested: Arc<AtomicBool>,
    hwnd: isize,
    standalone: bool,
    hotkey_registered: bool,
    /// 光标在顶部热区连续命中的定时器次数（用于防误触）。
    reveal_hits: u8,
    was_lbutton_down: bool,
    theme_version: u64,
    /// 全屏应用覆盖时暂时隐藏绘制（窗口保留透明帧，定时器继续探测退出全屏）。
    auto_hidden: bool,
    /// 正在播放向上滑出淡出的隐藏动画；动画结束才真正隐藏窗口。
    hiding: bool,
    last_overlay_monitor: Option<(i32, i32)>,
    last_monitor_choice: MonitorChoice,
    /// 鼠标自动避让的滚动光标状态（靠近收缩 / 边界上移唤出）。
    avoid_tracker: AvoidTracker,
}

impl IslandApp {
    #[allow(clippy::too_many_arguments)]
    fn new(
        open_flag: Arc<AtomicBool>,
        expanded_flag: Arc<AtomicBool>,
        media: Arc<media::MediaController>,
        lyrics_display: Arc<AtomicU8>,
        hide_on_fullscreen: Arc<AtomicBool>,
        monitor: Arc<AtomicU8>,
        lyric_offset_ms: Arc<AtomicI32>,
        quick_douyin: Arc<AtomicBool>,
        show_audio_spectrum: Arc<AtomicBool>,
        auto_avoid: Arc<AtomicBool>,
        avoid_sensitivity: Arc<AtomicU8>,
        settings_panel: SettingsPanelHost,
        hwnd: isize,
        standalone: bool,
        exit_requested: Arc<AtomicBool>,
    ) -> Self {
        let mut ui = UiState::new();
        ui.set_theme(crate::theme::is_light());
        ui.set_lyrics_display_mode(LyricsDisplayMode::from_u8(
            lyrics_display.load(Ordering::SeqCst),
        ));
        ui.set_show_audio_spectrum(show_audio_spectrum.load(Ordering::SeqCst));
        let offset_ms = lyric_offset_ms.load(Ordering::SeqCst) as i64;
        ui.set_lyric_offset_ms(offset_ms);
        expanded_flag.store(false, Ordering::SeqCst);
        let last_monitor_choice = MonitorChoice::from_u8(monitor.load(Ordering::SeqCst));
        let island_height = Arc::new(AtomicU32::new(ui.window_size().1.to_bits()));
        let lyrics_overlay =
            match LyricsOverlay::start(Arc::clone(&island_height), media.audio_handle()) {
                Ok(overlay) => {
                    overlay.set_lyric_offset_ms(offset_ms);
                    overlay.set_show_audio_spectrum(show_audio_spectrum.load(Ordering::SeqCst));
                    Some(overlay)
                }
                Err(error) => {
                    eprintln!("[winx] 启动顶层歌词窗口失败：{error}");
                    None
                }
            };
        let hotkey_registered = register_toggle_hotkey(hwnd);
        if !hotkey_registered {
            eprintln!("[winx] 全局快捷键 Ctrl+Alt+Q 注册失败（可能已被其它程序占用）");
        }
        Self {
            ui,
            media,
            lyrics_overlay,
            lyrics_display,
            hide_on_fullscreen,
            monitor,
            lyric_offset_ms,
            quick_douyin,
            show_audio_spectrum,
            auto_avoid,
            avoid_sensitivity,
            island_height,
            open_flag,
            expanded_flag,
            settings_panel,
            tray: standalone.then(|| TrayIcon::new(hwnd)).flatten(),
            exit_requested,
            hwnd,
            standalone,
            hotkey_registered,
            reveal_hits: 0,
            was_lbutton_down: false,
            theme_version: crate::theme::theme_version(),
            auto_hidden: false,
            hiding: false,
            last_overlay_monitor: None,
            last_monitor_choice,
            avoid_tracker: AvoidTracker::default(),
        }
    }

    fn lyrics_mode(&self) -> LyricsDisplayMode {
        LyricsDisplayMode::from_u8(self.lyrics_display.load(Ordering::SeqCst))
    }

    fn overlay_enabled(&self) -> bool {
        self.lyrics_mode() == LyricsDisplayMode::Overlay
    }

    fn monitor_choice(&self) -> MonitorChoice {
        MonitorChoice::from_u8(self.monitor.load(Ordering::SeqCst))
    }

    /// 同步跨线程歌词显示模式：切换灵动岛内/独立窗口渲染并更新独立窗口启用状态。
    fn sync_lyrics_mode(&mut self, env: &WindowEnv) -> bool {
        let mode = self.lyrics_mode();
        if !self.ui.set_lyrics_display_mode(mode) {
            return false;
        }
        self.refresh_media_metrics(env);
        if let Some(overlay) = &self.lyrics_overlay {
            if self.open_flag.load(Ordering::SeqCst) && !self.auto_hidden {
                let snapshot = self.media.snapshot();
                overlay.update(mode == LyricsDisplayMode::Overlay, snapshot);
            } else {
                overlay.set_enabled(false);
            }
        }
        true
    }

    /// 同步歌词偏移校准到灵动岛与独立歌词窗口。
    fn sync_lyric_offset(&mut self, env: &WindowEnv) -> bool {
        let offset_ms = self.lyric_offset_ms.load(Ordering::SeqCst) as i64;
        let changed = self.ui.set_lyric_offset_ms(offset_ms);
        if let Some(overlay) = &self.lyrics_overlay {
            overlay.set_lyric_offset_ms(offset_ms);
        }
        if changed {
            self.refresh_media_metrics(env);
        }
        changed
    }

    /// 按设置把窗口对齐到目标显示器，并把同一显示器中心点同步给独立歌词窗口。
    fn apply_monitor_choice(&mut self, env: &mut WindowEnv) {
        let choice = self.monitor_choice();
        self.last_monitor_choice = choice;
        match choice {
            MonitorChoice::Cursor => env.refresh_monitor(),
            _ => match display::monitor_target_point(choice) {
                Some(point) => env.refresh_monitor_at(point),
                None => env.refresh_monitor(),
            },
        }
        let work = env.work();
        let center = (
            work.left + (work.right - work.left) / 2,
            work.top + (work.bottom - work.top) / 2,
        );
        if self.last_overlay_monitor != Some(center) {
            self.last_overlay_monitor = Some(center);
            if let Some(overlay) = &self.lyrics_overlay {
                overlay.set_monitor_point(Some(center));
            }
        }
    }

    /// 轮询前台全屏状态；进入全屏时绘制透明帧隐匿并停掉动画/媒体定时器，退出后恢复。
    fn poll_fullscreen(&mut self, env: &mut WindowEnv) {
        let should_hide =
            self.hide_on_fullscreen.load(Ordering::SeqCst) && display::foreground_is_fullscreen();
        if should_hide == self.auto_hidden {
            return;
        }
        self.auto_hidden = should_hide;
        if should_hide {
            self.ui.cancel_press();
            self.ui.pointer_moved(None);
            if let Some(overlay) = &self.lyrics_overlay {
                overlay.set_enabled(false);
            }
            env.kill_timer(TIMER_POLL_ID);
            env.kill_timer(TIMER_MEDIA_ID);
            self.reset_avoid_tracking();
            self.update_audio_capture();
            env.request_animation();
        } else if self.open_flag.load(Ordering::SeqCst) {
            self.sync_theme();
            if self.overlay_enabled() {
                let snapshot = self.media.snapshot();
                if let Some(overlay) = &self.lyrics_overlay {
                    overlay.update(true, snapshot);
                }
            }
            self.ui.restart_appear();
            self.reset_avoid_tracking();
            self.was_lbutton_down = button_down(VK_LBUTTON.0);
            self.update_audio_capture();
            env.request_animation();
            self.update_poll_timer(env);
            self.update_media_timer(env);
        }
    }

    fn sync_expanded(&self) {
        self.expanded_flag
            .store(self.ui.is_expanded(), Ordering::SeqCst);
    }

    fn update_island_height(&mut self) {
        let previous = self
            .island_height
            .swap(self.ui.window_size().1.to_bits(), Ordering::Relaxed);
        if previous != self.ui.window_size().1.to_bits() {
            if let Some(overlay) = &self.lyrics_overlay {
                overlay.notify_geometry();
            }
        }
    }

    fn sync_theme(&mut self) -> bool {
        let version = crate::theme::theme_version();
        if version == self.theme_version {
            return false;
        }
        self.theme_version = version;
        self.ui.set_theme(crate::theme::is_light());
        if let Some(overlay) = &self.lyrics_overlay {
            overlay.refresh_theme();
        }
        true
    }

    fn update_poll_timer(&mut self, env: &mut WindowEnv) {
        if self.open_flag.load(Ordering::SeqCst) && !self.auto_hidden && !self.hiding {
            env.ensure_timer(TIMER_POLL_ID, 30);
        } else {
            env.kill_timer(TIMER_POLL_ID);
        }
    }

    fn reset_avoid_tracking(&mut self) {
        self.ui.set_avoided(false);
        self.avoid_tracker.reset_armed();
    }

    fn update_media_timer(&mut self, env: &mut WindowEnv) {
        if env.is_visible()
            && self.open_flag.load(Ordering::SeqCst)
            && self.ui.media_needs_animation()
            && !self.auto_hidden
            && !self.hiding
        {
            env.ensure_timer(TIMER_MEDIA_ID, TIMER_MEDIA_INTERVAL);
        } else {
            env.kill_timer(TIMER_MEDIA_ID);
        }
    }

    fn refresh_media_metrics(&mut self, env: &WindowEnv) {
        if let Some(gfx) = env.gfx() {
            self.ui.refresh_media_metrics(gfx);
        }
    }

    /// 仅在灵动岛可见、频谱开启且正在播放时才运行 WASAPI 回环采集。
    fn update_audio_capture(&self) {
        let active = self.open_flag.load(Ordering::SeqCst)
            && !self.auto_hidden
            && !self.hiding
            && self.ui.show_audio_spectrum()
            && self.ui.is_media_playing();
        self.media.set_audio_capture_active(active);
    }

    /// 从 WASAPI 回环分析器读取实时频谱并交给界面；关闭频谱或未在播放时目标归零。
    fn poll_audio_spectrum(&mut self) {
        let bands = if self.ui.show_audio_spectrum() && self.ui.is_media_playing() {
            self.media.spectrum()
        } else {
            [0.0; super::audio::SPECTRUM_BANDS]
        };
        self.ui.set_audio_spectrum(bands);
        self.update_audio_capture();
    }

    /// 同步跨线程音频频谱显示开关；返回界面状态是否变化。
    fn sync_audio_spectrum(&mut self) -> bool {
        let enabled = self.show_audio_spectrum.load(Ordering::SeqCst);
        if let Some(overlay) = &self.lyrics_overlay {
            overlay.set_show_audio_spectrum(enabled);
        }
        if !self.ui.set_show_audio_spectrum(enabled) {
            self.update_audio_capture();
            return false;
        }
        if enabled {
            self.poll_audio_spectrum();
        } else {
            self.ui
                .set_audio_spectrum([0.0; super::audio::SPECTRUM_BANDS]);
            self.update_audio_capture();
        }
        true
    }

    fn show(&mut self, env: &mut WindowEnv, expand: bool) {
        self.sync_theme();
        self.sync_audio_spectrum();
        let mode = self.lyrics_mode();
        self.ui.set_lyrics_display_mode(mode);
        self.sync_lyric_offset(env);
        self.reveal_hits = 0;
        env.kill_timer(TIMER_REVEAL_ID);
        let was_hiding = self.hiding;
        let was_hidden = !env.is_visible() || was_hiding;
        self.hiding = false;
        if was_hidden {
            self.auto_hidden = false;
            self.apply_monitor_choice(env);
            self.open_flag.store(true, Ordering::SeqCst);
            let snapshot = self.media.snapshot();
            self.ui.set_media(snapshot.clone());
            self.poll_audio_spectrum();
            if was_hiding {
                // 隐藏滑出途中重新显示：从当前位置弹回，避免生硬地重新从顶部滑入。
                self.ui.cancel_hide();
                if expand {
                    self.ui.expand();
                } else {
                    self.ui.collapse();
                }
            } else {
                self.ui.on_show(expand);
            }
            self.update_island_height();
            self.refresh_media_metrics(env);
            if let Some(overlay) = &self.lyrics_overlay {
                if mode == LyricsDisplayMode::Overlay {
                    overlay.update(true, snapshot);
                } else {
                    overlay.set_enabled(false);
                }
            }
            self.was_lbutton_down = button_down(VK_LBUTTON.0);
            self.reset_avoid_tracking();
            env.ensure_timer(TIMER_CLOCK_ID, 1000);
            env.ensure_timer(TIMER_FULLSCREEN_ID, TIMER_FULLSCREEN_INTERVAL);
            env.request_show();
            env.request_animation();
        } else if !self.auto_hidden {
            if expand {
                self.ui.expand();
            }
            self.reset_avoid_tracking();
            self.apply_monitor_choice(env);
            env.request_animation();
        }
        env.ensure_timer(TIMER_FULLSCREEN_ID, TIMER_FULLSCREEN_INTERVAL);
        self.sync_expanded();
        self.poll_fullscreen(env);
        self.update_poll_timer(env);
        self.update_media_timer(env);
        if let Some(tray) = &self.tray {
            tray.set_visible(true);
        }
        self.settings_panel.refresh();
    }

    fn hide(&mut self, env: &mut WindowEnv) {
        self.open_flag.store(false, Ordering::SeqCst);
        self.expanded_flag.store(false, Ordering::SeqCst);
        self.auto_hidden = false;
        self.reveal_hits = 0;
        if let Some(overlay) = &self.lyrics_overlay {
            overlay.set_enabled(false);
        }
        self.reset_avoid_tracking();
        self.update_audio_capture();
        env.kill_timer(TIMER_POLL_ID);
        env.kill_timer(TIMER_MEDIA_ID);
        env.kill_timer(TIMER_CLOCK_ID);
        env.kill_timer(TIMER_FULLSCREEN_ID);
        env.kill_timer(TIMER_REVEAL_ID);
        if let Some(tray) = &self.tray {
            tray.set_visible(false);
        }
        self.settings_panel.refresh();
        if !env.is_visible() {
            self.hiding = false;
            self.ui.finish_hide();
            self.update_island_height();
            env.ensure_timer(TIMER_REVEAL_ID, TIMER_REVEAL_INTERVAL);
            return;
        }
        if self.hiding {
            return;
        }
        self.hiding = true;
        self.ui.begin_hide();
        env.request_animation();
    }

    fn finish_hide(&mut self, env: &mut WindowEnv) {
        self.hiding = false;
        self.ui.finish_hide();
        self.reset_avoid_tracking();
        self.update_island_height();
        env.hide_window();
        // 窗口隐藏后保留一个轻量光标侧写定时器：移到屏幕顶部中央即可无感唤出。
        env.ensure_timer(TIMER_REVEAL_ID, TIMER_REVEAL_INTERVAL);
        self.settings_panel.refresh();
    }

    fn toggle_island_visibility(&mut self, env: &mut WindowEnv) {
        if self.open_flag.load(Ordering::SeqCst) {
            self.hide(env);
        } else {
            self.show(env, false);
        }
    }

    /// 光标是否位于当前灵动岛目标显示器的顶部中央隐形热区。
    fn cursor_in_hot_zone(&self, env: &WindowEnv, cursor: POINT) -> bool {
        let (work, scale) = match self.monitor_choice() {
            MonitorChoice::Cursor => {
                let (work, dpi) = cursor_monitor_info();
                (work, (dpi / 96.0).max(0.5))
            }
            _ => (env.work(), env.scale()),
        };
        in_top_hot_zone(work, scale, (cursor.x, cursor.y))
    }

    fn open_island_menu(&mut self, env: &mut WindowEnv) {
        let visible = self.open_flag.load(Ordering::SeqCst);
        let quick_douyin = self.quick_douyin.load(Ordering::SeqCst);
        match tray::popup_menu(env.hwnd(), visible, self.standalone, quick_douyin) {
            Some(tray::MENU_TOGGLE) => self.toggle_island_visibility(env),
            Some(tray::MENU_DOUYIN) => {
                if let Err(error) = super::douyin_window::open_quick_douyin_window() {
                    eprintln!("[winx] 打开抖音窗口失败：{error}");
                }
            }
            Some(tray::MENU_SETTINGS) => {
                let _ = self.settings_panel.show();
            }
            Some(tray::MENU_EXIT) => {
                self.exit_requested.store(true, Ordering::SeqCst);
            }
            _ => {}
        }
    }

    fn handle_tray_event(&mut self, env: &mut WindowEnv, lparam: isize) {
        let event = lparam as u32 & 0xFFFF;
        match event {
            WM_LBUTTONUP => self.toggle_island_visibility(env),
            WM_RBUTTONUP | WM_CONTEXTMENU => self.open_island_menu(env),
            _ => {}
        }
    }

    fn collapse_from_poll(&mut self, env: &mut WindowEnv) {
        self.ui.collapse();
        self.reset_avoid_tracking();
        self.sync_expanded();
        self.update_island_height();
        self.update_poll_timer(env);
        env.request_animation();
    }

    fn set_expanded(&mut self, env: &mut WindowEnv, expand: bool) {
        if !env.is_visible() {
            if expand {
                self.show(env, true);
            }
            return;
        }
        self.sync_theme();
        if expand {
            self.ui.expand();
        } else {
            self.ui.collapse();
        }
        self.reset_avoid_tracking();
        self.sync_expanded();
        self.update_island_height();
        self.update_poll_timer(env);
        self.update_media_timer(env);
        if !self.auto_hidden {
            env.request_animation();
        }
    }

    /// 当前可见灵动岛在屏幕上的矩形（用于点击外部检测）。
    fn island_screen_rect(&self, env: &WindowEnv) -> (f32, f32, f32, f32) {
        let scale = env.scale();
        let work = env.work();
        let (pixel_w, _) = env.pixel_size();
        let work_w = (work.right - work.left).max(1);
        let center_x = work.left + work_w / 2;
        let x = (center_x - pixel_w / 2).clamp(work.left, (work.right - pixel_w).max(work.left));
        let top = work.top + (TOP_MARGIN * scale).round() as i32;
        let (island_w, island_h) = self.ui.window_size();
        let left = x as f32 + (ISLAND_CANVAS_W - island_w) * 0.5 * scale;
        (left, top as f32, island_w * scale, island_h * scale)
    }

    /// 隐藏状态下轮询顶部中央隐形热区：停留约 180ms 且前台不是全屏应用时滑入显示。
    fn poll_hidden_reveal(&mut self, env: &mut WindowEnv) {
        if env.is_visible() || self.open_flag.load(Ordering::SeqCst) || self.hiding {
            self.reveal_hits = 0;
            env.kill_timer(TIMER_REVEAL_ID);
            return;
        }
        let mut cursor = POINT::default();
        if unsafe { GetCursorPos(&mut cursor) }.is_err() {
            self.reveal_hits = 0;
            return;
        }
        let muted_fullscreen =
            self.hide_on_fullscreen.load(Ordering::SeqCst) && display::foreground_is_fullscreen();
        if !muted_fullscreen && self.cursor_in_hot_zone(env, cursor) {
            self.reveal_hits = self.reveal_hits.saturating_add(1);
            if self.reveal_hits >= HOT_ZONE_DWELL_TICKS {
                self.reveal_hits = 0;
                self.show(env, false);
            }
        } else {
            self.reveal_hits = 0;
        }
    }

    fn poll_pointer(&mut self, env: &mut WindowEnv) {
        if self.auto_hidden || !self.open_flag.load(Ordering::SeqCst) || self.hiding {
            env.kill_timer(TIMER_POLL_ID);
            return;
        }
        let mut cursor = POINT::default();
        if unsafe { GetCursorPos(&mut cursor) }.is_err() {
            return;
        }
        if self.ui.is_expanded() {
            // 展开态保持原有交互：点击外部 / Esc 收起，不自动避让。
            let (left, top, width, height) = self.island_screen_rect(env);
            let inside = (cursor.x as f32) >= left
                && (cursor.x as f32) < left + width
                && (cursor.y as f32) >= top
                && (cursor.y as f32) < top + height;

            let lbutton_down = button_down(VK_LBUTTON.0);
            let outside_click = lbutton_down && !self.was_lbutton_down && !inside;
            self.was_lbutton_down = lbutton_down;
            if outside_click || button_down(VK_ESCAPE.0) {
                self.collapse_from_poll(env);
            }
            return;
        }

        self.was_lbutton_down = button_down(VK_LBUTTON.0);
        if !self.auto_avoid.load(Ordering::SeqCst) {
            // 关闭自动避让：若正处于收缩态立即恢复，并重置触发状态等待重新开启。
            self.avoid_tracker.reset_armed();
            if self.ui.is_avoiding() {
                self.ui.set_avoided(false);
                env.request_animation();
            }
            return;
        }
        let scale = env.scale();
        let sensitivity = AvoidSensitivity::from_u8(self.avoid_sensitivity.load(Ordering::SeqCst));
        let (left, top, width, height) = self.island_screen_rect(env);
        let in_zone = cursor_in_avoid_zone(
            left,
            top,
            width,
            height,
            (cursor.x, cursor.y),
            scale,
            sensitivity,
        );
        let in_sliver = cursor_in_avoid_sliver(left, top, width, (cursor.x, cursor.y), scale);
        let signal = self.avoid_tracker.step(
            (cursor.x, cursor.y),
            in_zone,
            in_sliver,
            scale,
            self.ui.is_avoiding(),
        );
        match signal {
            AvoidSignal::Retract => {
                // 初次靠近：向上收缩只保留极小边界，避免遮挡顶部区域/误触。
                self.ui.pointer_moved(None);
                self.ui.set_avoided(true);
                env.request_animation();
            }
            AvoidSignal::Reveal | AvoidSignal::Restore => {
                // 抵达极小边界并继续上移，或离开触发区：向下恢复正常显示。
                self.ui.set_avoided(false);
                env.request_animation();
            }
            AvoidSignal::None => {}
        }
    }
}

impl Drop for IslandApp {
    fn drop(&mut self) {
        self.open_flag.store(false, Ordering::SeqCst);
        if self.hotkey_registered {
            self.hotkey_registered = false;
            unregister_toggle_hotkey(self.hwnd);
        }
    }
}

impl LayeredApp for IslandApp {
    fn canvas_size(&self, _env: &WindowEnv) -> (f32, f32) {
        (ISLAND_CANVAS_W, ISLAND_CANVAS_H)
    }

    fn window_origin(&self, env: &WindowEnv, pixel_size: (i32, i32)) -> (i32, i32) {
        let work = env.work();
        let (width, height) = pixel_size;
        let work_w = (work.right - work.left).max(1);
        let center_x = work.left + work_w / 2;
        let top_margin = (TOP_MARGIN * env.scale()).round() as i32;
        let max_y = (work.bottom - height).max(work.top);
        let y = (work.top + top_margin).min(max_y);
        let x = (center_x - width / 2).clamp(work.left, (work.right - width).max(work.left));
        (x, y)
    }

    fn draw(&self, gfx: &Gfx) {
        if self.auto_hidden {
            return;
        }
        self.ui.draw(gfx);
    }

    fn frame(&mut self, env: &mut WindowEnv, elapsed_ms: f64) -> bool {
        if self.auto_hidden {
            return false;
        }
        let theme_changed = self.sync_theme();
        let spectrum_changed = self.sync_audio_spectrum();
        let dt = ((elapsed_ms / 1000.0) as f32).clamp(0.0, 0.05);
        let active = self.ui.step(dt);
        if self.hiding {
            if self.ui.hide_settled() {
                self.finish_hide(env);
                return false;
            }
            return true;
        }
        let mode_changed = self.sync_lyrics_mode(env);
        self.sync_expanded();
        self.update_island_height();
        self.update_poll_timer(env);
        self.update_media_timer(env);
        active || theme_changed || mode_changed || spectrum_changed
    }

    fn hit_test(&self, point: (f32, f32)) -> bool {
        !self.auto_hidden && !self.hiding && self.ui.contains_point(point.0, point.1)
    }

    fn cursor_hand(&self) -> bool {
        !self.auto_hidden && !self.hiding && self.ui.wants_hand()
    }

    fn on_mouse_move(&mut self, env: &mut WindowEnv, point: (f32, f32)) {
        if self.auto_hidden || self.hiding {
            return;
        }
        if self.ui.pointer_moved(Some(point)) {
            self.refresh_media_metrics(env);
            env.request_animation();
        }
    }

    fn on_mouse_leave(&mut self, env: &mut WindowEnv) {
        if self.auto_hidden || self.hiding {
            return;
        }
        if self.ui.pointer_moved(None) {
            env.request_animation();
        }
    }

    fn on_mouse_down(&mut self, env: &mut WindowEnv, point: (f32, f32)) -> bool {
        if self.auto_hidden || self.hiding {
            return false;
        }
        self.was_lbutton_down = true;
        if self.ui.mouse_down(point.0, point.1) {
            env.request_animation();
            true
        } else {
            false
        }
    }

    fn on_mouse_up(&mut self, env: &mut WindowEnv, point: (f32, f32)) {
        if self.auto_hidden || self.hiding {
            return;
        }
        if let Some(command) = self.ui.mouse_up(point.0, point.1) {
            self.media.send(command);
        }
        self.reset_avoid_tracking();
        self.sync_expanded();
        self.update_island_height();
        self.refresh_media_metrics(env);
        self.was_lbutton_down = button_down(VK_LBUTTON.0);
        env.request_animation();
    }

    fn on_right_click(&mut self, env: &mut WindowEnv, point: (f32, f32)) {
        if !self.auto_hidden && !self.hiding && self.ui.contains_point(point.0, point.1) {
            // 右键灵动岛打开独立设置面板；若面板启动失败则退化为隐藏灵动岛。
            if self.settings_panel.show().is_err() {
                self.hide(env);
            }
        }
    }

    fn on_capture_changed(&mut self, env: &mut WindowEnv) {
        if self.auto_hidden || self.hiding {
            return;
        }
        self.ui.cancel_press();
        env.request_animation();
    }

    fn on_timer(&mut self, env: &mut WindowEnv, id: usize, _elapsed_ms: f64) {
        if self.sync_theme() && !self.auto_hidden {
            env.request_animation();
        }
        match id {
            TIMER_POLL_ID => {
                if !self.auto_hidden && self.open_flag.load(Ordering::SeqCst) && !self.hiding {
                    self.poll_pointer(env);
                } else {
                    env.kill_timer(TIMER_POLL_ID);
                }
            }
            TIMER_CLOCK_ID => {
                if self.open_flag.load(Ordering::SeqCst) {
                    let changed = self.ui.refresh_clock();
                    if changed && !self.auto_hidden {
                        env.request_animation();
                    }
                }
            }
            TIMER_MEDIA_ID => {
                if env.is_visible() && self.ui.media_needs_animation() && !self.auto_hidden {
                    self.poll_audio_spectrum();
                    self.ui
                        .advance_media_phase(TIMER_MEDIA_INTERVAL as f32 / 1000.0);
                    self.refresh_media_metrics(env);
                    env.request_animation();
                } else {
                    env.kill_timer(TIMER_MEDIA_ID);
                }
            }
            TIMER_FULLSCREEN_ID => {
                if self.open_flag.load(Ordering::SeqCst) {
                    // 固定显示器时周期性重新对齐（显示/DPI 变化后恢复）；跟随鼠标模式不重复刷新。
                    let before_work = env.work();
                    let before_dpi = env.dpi();
                    if self.monitor_choice() != MonitorChoice::Cursor {
                        self.apply_monitor_choice(env);
                    }
                    if env.work() != before_work || (env.dpi() - before_dpi).abs() > 0.5 {
                        env.request_animation();
                    }
                    self.poll_fullscreen(env);
                } else {
                    env.kill_timer(TIMER_FULLSCREEN_ID);
                }
            }
            TIMER_REVEAL_ID => self.poll_hidden_reveal(env),
            _ => {}
        }
    }

    fn on_message(
        &mut self,
        env: &mut WindowEnv,
        msg: u32,
        wparam: usize,
        lparam: isize,
    ) -> Option<isize> {
        match msg {
            WM_HOTKEY if wparam == HOTKEY_TOGGLE_ID as usize => {
                self.toggle_island_visibility(env);
                Some(0)
            }
            WM_APP_SHOW => {
                self.show(env, wparam != 0);
                Some(0)
            }
            tray::WM_APP_TRAY => {
                self.handle_tray_event(env, lparam);
                Some(0)
            }
            WM_APP_HIDE => {
                self.hide(env);
                Some(0)
            }
            WM_APP_SET_EXPANDED => {
                self.set_expanded(env, wparam != 0);
                Some(0)
            }
            WM_APP_THEME_REFRESH => {
                if self.sync_theme() && env.is_visible() && !self.auto_hidden {
                    env.request_animation();
                }
                Some(0)
            }
            WM_APP_LYRICS_MODE => {
                if self.sync_lyrics_mode(env) && env.is_visible() && !self.auto_hidden {
                    env.request_animation();
                }
                Some(0)
            }
            WM_APP_DISPLAY_SETTINGS => {
                if self.monitor_choice() != self.last_monitor_choice {
                    self.apply_monitor_choice(env);
                }
                self.poll_fullscreen(env);
                if env.is_visible() && !self.auto_hidden {
                    env.request_animation();
                }
                Some(0)
            }
            WM_APP_LYRIC_OFFSET => {
                if self.sync_lyric_offset(env) && env.is_visible() && !self.auto_hidden {
                    env.request_animation();
                }
                Some(0)
            }
            WM_APP_AUDIO_SPECTRUM => {
                if self.sync_audio_spectrum() {
                    self.update_island_height();
                    self.update_media_timer(env);
                    if env.is_visible() && !self.auto_hidden {
                        env.request_animation();
                    }
                }
                Some(0)
            }
            media::WM_APP_MEDIA => {
                let snapshot = self.media.snapshot();
                let changed = self.ui.set_media(snapshot.clone());
                self.poll_audio_spectrum();
                self.refresh_media_metrics(env);
                if self.open_flag.load(Ordering::SeqCst)
                    && !self.auto_hidden
                    && self.overlay_enabled()
                {
                    if let Some(overlay) = &self.lyrics_overlay {
                        overlay.update(true, snapshot);
                    }
                }
                self.update_media_timer(env);
                if changed && env.is_visible() && !self.auto_hidden {
                    env.request_animation();
                }
                Some(0)
            }
            _ => None,
        }
    }

    fn on_surface_changed(&mut self, env: &mut WindowEnv) {
        let work = env.work();
        let center = (
            work.left + (work.right - work.left) / 2,
            work.top + (work.bottom - work.top) / 2,
        );
        if self.last_overlay_monitor != Some(center) {
            self.last_overlay_monitor = Some(center);
            if let Some(overlay) = &self.lyrics_overlay {
                overlay.set_monitor_point(Some(center));
            }
        }
        self.ui.invalidate_lyric_layout();
        self.refresh_media_metrics(env);
    }

    fn on_close(&mut self, env: &mut WindowEnv) {
        self.hide(env);
    }

    fn on_destroy(&mut self, _env: &mut WindowEnv) {
        self.open_flag.store(false, Ordering::SeqCst);
        self.auto_hidden = false;
        self.hiding = false;
        self.reveal_hits = 0;
        if self.hotkey_registered {
            self.hotkey_registered = false;
            unregister_toggle_hotkey(self.hwnd);
        }
        self.tray = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use winx_ui::WorkArea;

    #[test]
    fn top_hot_zone_matches_center_edge_only() {
        let primary = WorkArea {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1040,
        };
        assert!(in_top_hot_zone(primary, 1.0, (960, 0)));
        assert!(in_top_hot_zone(primary, 1.0, (850, 5)));
        assert!(!in_top_hot_zone(primary, 1.0, (849, 0)));
        assert!(!in_top_hot_zone(primary, 1.0, (960, 6)));

        let secondary = WorkArea {
            left: 1920,
            top: 40,
            right: 3840,
            bottom: 1080,
        };
        assert!(in_top_hot_zone(secondary, 1.5, (2880, 45)));
        assert!(!in_top_hot_zone(secondary, 1.5, (2880, 49)));
    }

    #[test]
    fn avoid_zone_and_tiny_sliver_geometry() {
        let (left, top, width, height) = (900.0, 0.0, 144.0, 34.0);
        // 靠近（标准：左右 24、下方 22 的外扩区域）命中触发区。
        assert!(cursor_in_avoid_zone(
            left,
            top,
            width,
            height,
            (888, 40),
            1.0,
            AvoidSensitivity::Standard
        ));
        assert!(cursor_in_avoid_zone(
            left,
            top,
            width,
            height,
            (960, 55),
            1.0,
            AvoidSensitivity::Standard
        ));
        assert!(!cursor_in_avoid_zone(
            left,
            top,
            width,
            height,
            (960, 57),
            1.0,
            AvoidSensitivity::Standard
        ));
        assert!(!cursor_in_avoid_zone(
            left,
            top,
            width,
            height,
            (875, 20),
            1.0,
            AvoidSensitivity::Standard
        ));
        // 近 / 远灵敏度扩展或收紧触发区。
        assert!(!cursor_in_avoid_zone(
            left,
            top,
            width,
            height,
            (960, 50),
            1.0,
            AvoidSensitivity::Near
        ));
        assert!(cursor_in_avoid_zone(
            left,
            top,
            width,
            height,
            (960, 65),
            1.0,
            AvoidSensitivity::Far
        ));
        // 极小边界仅覆盖顶部 AVOID_SLIVER_H 高度。
        assert!(cursor_in_avoid_sliver(left, top, width, (960, 5), 1.0));
        assert!(!cursor_in_avoid_sliver(left, top, width, (960, 7), 1.0));
        assert!(!cursor_in_avoid_sliver(left, top, width, (890, 3), 1.0));
    }

    #[test]
    fn avoid_tracker_retracts_on_approach_and_only_reveals_on_upward_sliver_push() {
        let mut tracker = AvoidTracker::default();
        tracker.reset_armed();
        // 首次在远处：解除初始布防（避免启动/显示时恰好停在区域内被立刻收起）。
        assert_eq!(
            tracker.step((960, 120), false, false, 1.0, false),
            AvoidSignal::None
        );
        // 初次靠近触发区：向上收缩。
        assert_eq!(
            tracker.step((960, 50), true, false, 1.0, false),
            AvoidSignal::Retract
        );
        // 到达极小边界且继续向上移动：触发正常显示。
        assert_eq!(
            tracker.step((960, 4), true, true, 1.0, true),
            AvoidSignal::Reveal
        );

        // 另一种情形：从侧面进入边界后必须继续向上移动才唤出。
        let mut tracker = AvoidTracker::default();
        tracker.reset_armed();
        assert_eq!(
            tracker.step((800, 5), false, false, 1.0, false),
            AvoidSignal::None
        );
        // 从侧面水平进入极小边界（同 y，无向上位移）：先收缩，不直接唤出。
        assert_eq!(
            tracker.step((960, 5), true, true, 1.0, false),
            AvoidSignal::Retract
        );
        // 停在边界：无向上移动，不唤出。
        assert_eq!(
            tracker.step((960, 5), true, true, 1.0, true),
            AvoidSignal::None
        );
        // 缓慢上移 1px（未达阈值 2px）：仍不唤出。
        assert_eq!(
            tracker.step((960, 4), true, true, 1.0, true),
            AvoidSignal::None
        );
        // 继续上移累计达到阈值：正常向下显示。
        assert_eq!(
            tracker.step((960, 3), true, true, 1.0, true),
            AvoidSignal::Reveal
        );
        // 已恢复显示且仍在区域内：不会再次立即收缩。
        assert_eq!(
            tracker.step((960, 2), true, true, 1.0, false),
            AvoidSignal::None
        );
        // 离开触发区后再靠近：重新收缩。
        assert_eq!(
            tracker.step((960, 100), false, false, 1.0, false),
            AvoidSignal::None
        );
        assert_eq!(
            tracker.step((960, 50), true, false, 1.0, false),
            AvoidSignal::Retract
        );
        // 收缩状态下离开触发区：恢复正常显示。
        assert_eq!(
            tracker.step((960, 100), false, false, 1.0, true),
            AvoidSignal::Restore
        );
    }
}
