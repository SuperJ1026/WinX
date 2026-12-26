//! WinX 独立设置面板：不依赖 Tauri / WebView 的原生 Direct2D 设置窗口。
//!
//! 面板通过 [`SettingsPanelHost`] 由 [`super::app::NativeWindow`] 持有，可在独立运行
//! `winx.exe`（尤其 release 无控制台模式）中通过右键灵动岛 / 控制台
//! `settings` 命令 / `winx.exe --settings` 打开。
//!
//! - 所有控件（歌词显示位置、全屏自动隐藏、停靠显示器、歌词偏移校准）都直接读写
//!   [`NativeWindow`](super::app::NativeWindow) 共享的原子设置，并复用已有的
//!   `WM_APP_LYRICS_MODE` / `WM_APP_DISPLAY_SETTINGS` / `WM_APP_LYRIC_OFFSET` 消息让灵动岛立即生效；
//! - 每次更改都通过 `settings::save` 写入 `%APPDATA%\WinX\settings.json`；
//! - 面板固定透明画布 + 分层窗口，和灵动岛共用 `theme::Palette` 明暗主题与 `winx-ui` 渲染资源。

use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicIsize, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};

use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_APP};

use winx_ui::gfx::{Color, Font, Gfx, Rect, TextAlign, VAlign};
use winx_ui::{LayeredApp, LayeredWindow, WindowEnv, WindowSpec};

use super::app::{
    WM_APP_AUDIO_SPECTRUM, WM_APP_DISPLAY_SETTINGS, WM_APP_HIDE, WM_APP_LYRICS_MODE,
    WM_APP_LYRIC_OFFSET, WM_APP_SHOW, WM_APP_THEME_REFRESH,
};
use super::ui::icons::{draw_icon, Icon};
use crate::settings::{
    self, AvoidSensitivity, LyricsDisplayMode, MonitorChoice, ThemeChoice, WinxSettings,
    LYRIC_OFFSET_MAX_MS, LYRIC_OFFSET_MIN_MS,
};
use crate::theme;

const CLASS_NAME: &str = "WinXSettingsWindow";
const WINDOW_TITLE: &str = "WinX 设置";

const CANVAS_W: f32 = 500.0;
const CANVAS_H: f32 = 746.0;
const CARD: Rect = Rect::new(18.0, 18.0, 464.0, 710.0);

const WM_SETTINGS_SHOW: u32 = WM_APP + 1;
const WM_SETTINGS_REFRESH: u32 = WM_APP + 2;
const WM_SETTINGS_HIDE: u32 = WM_APP + 3;
const TIMER_THEME_ID: usize = 30;
const TIMER_THEME_INTERVAL: u32 = 1000;

// 控件命中矩形（与绘制布局严格一致）。
const CLOSE_RECT: Rect = Rect::new(430.0, 28.0, 28.0, 28.0);
const LYRICS_ISLAND_RECT: Rect = Rect::new(267.0, 83.0, 95.0, 28.0);
const LYRICS_OVERLAY_RECT: Rect = Rect::new(366.0, 83.0, 95.0, 28.0);
const FULLSCREEN_SWITCH_RECT: Rect = Rect::new(410.0, 124.0, 50.0, 40.0);
const AUDIO_SPECTRUM_SWITCH_RECT: Rect = Rect::new(410.0, 178.0, 50.0, 40.0);
const THEME_SYSTEM_RECT: Rect = Rect::new(267.0, 235.0, 63.0, 28.0);
const THEME_LIGHT_RECT: Rect = Rect::new(331.0, 235.0, 63.0, 28.0);
const THEME_DARK_RECT: Rect = Rect::new(395.0, 235.0, 65.0, 28.0);
const AUTO_START_SWITCH_RECT: Rect = Rect::new(410.0, 278.0, 50.0, 40.0);
const AUTO_AVOID_SWITCH_RECT: Rect = Rect::new(410.0, 328.0, 50.0, 40.0);
const AVOID_NEAR_RECT: Rect = Rect::new(239.0, 335.0, 50.0, 28.0);
const AVOID_STANDARD_RECT: Rect = Rect::new(291.0, 335.0, 50.0, 28.0);
const AVOID_FAR_RECT: Rect = Rect::new(343.0, 335.0, 48.0, 28.0);
const MONITOR_X0: f32 = 36.0;
const MONITOR_Y: f32 = 422.0;
const MONITOR_W: f32 = 80.0;
const MONITOR_H: f32 = 30.0;
const MONITOR_GAP: f32 = 7.0;
const OFFSET_MINUS_RECT: Rect = Rect::new(36.0, 504.0, 40.0, 30.0);
const OFFSET_PLUS_RECT: Rect = Rect::new(346.0, 504.0, 40.0, 30.0);
const OFFSET_RESET_RECT: Rect = Rect::new(396.0, 504.0, 68.0, 30.0);
const OFFSET_SLIDER_HIT: Rect = Rect::new(84.0, 498.0, 252.0, 42.0);
const OFFSET_TRACK_X: f32 = 92.0;
const OFFSET_TRACK_Y: f32 = 519.0;
const OFFSET_TRACK_W: f32 = 242.0;
const QUICK_DOUYIN_SWITCH_RECT: Rect = Rect::new(410.0, 568.0, 50.0, 40.0);
const TOGGLE_ISLAND_RECT: Rect = Rect::new(36.0, 670.0, 124.0, 36.0);
const CLOSE_PANEL_RECT: Rect = Rect::new(172.0, 670.0, 96.0, 36.0);
const EXIT_RECT: Rect = Rect::new(280.0, 670.0, 84.0, 36.0);
const OPEN_DOUYIN_RECT: Rect = Rect::new(372.0, 670.0, 92.0, 36.0);

const MONITOR_OPTIONS: [MonitorChoice; 5] = [
    MonitorChoice::Cursor,
    MonitorChoice::Primary,
    MonitorChoice::Display2,
    MonitorChoice::Display3,
    MonitorChoice::Display4,
];

fn monitor_label(choice: MonitorChoice) -> &'static str {
    match choice {
        MonitorChoice::Cursor => "跟随鼠标",
        MonitorChoice::Primary => "主显示器",
        MonitorChoice::Display2 => "显示器 2",
        MonitorChoice::Display3 => "显示器 3",
        MonitorChoice::Display4 => "显示器 4",
    }
}

fn monitor_rect(choice: MonitorChoice) -> Rect {
    let index = MONITOR_OPTIONS
        .iter()
        .position(|item| *item == choice)
        .unwrap_or(0) as f32;
    Rect::new(
        MONITOR_X0 + index * (MONITOR_W + MONITOR_GAP),
        MONITOR_Y,
        MONITOR_W,
        MONITOR_H,
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PanelHit {
    Close,
    LyricsIsland,
    LyricsOverlay,
    Fullscreen,
    AudioSpectrum,
    Theme(ThemeChoice),
    AutoStart,
    AutoAvoid,
    AvoidSensitivity(AvoidSensitivity),
    QuickDouyin,
    Monitor(MonitorChoice),
    OffsetMinus,
    OffsetPlus,
    OffsetReset,
    OffsetSlider,
    ToggleIsland,
    OpenDouyin,
    ClosePanel,
    Exit,
}

fn hit_at(x: f32, y: f32, show_exit: bool, quick_douyin: bool) -> Option<PanelHit> {
    if !CARD.contains(x, y) {
        return None;
    }
    let hits = [
        (CLOSE_RECT, PanelHit::Close),
        (LYRICS_ISLAND_RECT, PanelHit::LyricsIsland),
        (LYRICS_OVERLAY_RECT, PanelHit::LyricsOverlay),
        (FULLSCREEN_SWITCH_RECT, PanelHit::Fullscreen),
        (AUDIO_SPECTRUM_SWITCH_RECT, PanelHit::AudioSpectrum),
        (THEME_SYSTEM_RECT, PanelHit::Theme(ThemeChoice::System)),
        (THEME_LIGHT_RECT, PanelHit::Theme(ThemeChoice::Light)),
        (THEME_DARK_RECT, PanelHit::Theme(ThemeChoice::Dark)),
        (AUTO_START_SWITCH_RECT, PanelHit::AutoStart),
        (AUTO_AVOID_SWITCH_RECT, PanelHit::AutoAvoid),
        (
            AVOID_NEAR_RECT,
            PanelHit::AvoidSensitivity(AvoidSensitivity::Near),
        ),
        (
            AVOID_STANDARD_RECT,
            PanelHit::AvoidSensitivity(AvoidSensitivity::Standard),
        ),
        (
            AVOID_FAR_RECT,
            PanelHit::AvoidSensitivity(AvoidSensitivity::Far),
        ),
        (QUICK_DOUYIN_SWITCH_RECT, PanelHit::QuickDouyin),
        (OFFSET_MINUS_RECT, PanelHit::OffsetMinus),
        (OFFSET_PLUS_RECT, PanelHit::OffsetPlus),
        (OFFSET_RESET_RECT, PanelHit::OffsetReset),
        (OFFSET_SLIDER_HIT, PanelHit::OffsetSlider),
        (TOGGLE_ISLAND_RECT, PanelHit::ToggleIsland),
        (CLOSE_PANEL_RECT, PanelHit::ClosePanel),
    ];
    for (rect, hit) in hits {
        if rect.contains(x, y) {
            return Some(hit);
        }
    }
    if quick_douyin && OPEN_DOUYIN_RECT.contains(x, y) {
        return Some(PanelHit::OpenDouyin);
    }
    if show_exit && EXIT_RECT.contains(x, y) {
        return Some(PanelHit::Exit);
    }
    for choice in MONITOR_OPTIONS {
        if monitor_rect(choice).contains(x, y) {
            return Some(PanelHit::Monitor(choice));
        }
    }
    None
}

struct PanelShared {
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
    island_visible: Arc<AtomicBool>,
    data_dir: Mutex<PathBuf>,
    show_exit: AtomicBool,
    exit_requested: Arc<AtomicBool>,
}

impl PanelShared {
    fn settings(&self) -> WinxSettings {
        WinxSettings {
            lyrics_display: LyricsDisplayMode::from_u8(self.lyrics_display.load(Ordering::SeqCst)),
            hide_on_fullscreen: self.hide_on_fullscreen.load(Ordering::SeqCst),
            monitor: MonitorChoice::from_u8(self.monitor.load(Ordering::SeqCst)),
            lyric_offset_ms: self.lyric_offset_ms.load(Ordering::SeqCst) as i64,
            quick_douyin: self.quick_douyin.load(Ordering::SeqCst),
            show_audio_spectrum: self.show_audio_spectrum.load(Ordering::SeqCst),
            theme_mode: ThemeChoice::from_u8(self.theme_mode.load(Ordering::SeqCst)),
            auto_start: self.auto_start.load(Ordering::SeqCst),
            auto_avoid: self.auto_avoid.load(Ordering::SeqCst),
            avoid_sensitivity: AvoidSensitivity::from_u8(
                self.avoid_sensitivity.load(Ordering::SeqCst),
            ),
        }
    }

    fn save(&self) -> Result<(), String> {
        let dir = self
            .data_dir
            .lock()
            .map(|guard| guard.clone())
            .unwrap_or_else(|poisoned| poisoned.into_inner().clone());
        settings::save(&dir, &self.settings())
    }

    fn post_island(&self, msg: u32, wparam: usize) {
        let hwnd = self.island_hwnd.load(Ordering::SeqCst);
        if hwnd == 0 {
            return;
        }
        unsafe {
            let _ = PostMessageW(
                Some(HWND(hwnd as *mut c_void)),
                msg,
                WPARAM(wparam),
                LPARAM(0),
            );
        }
    }

    fn set_offset(&self, offset_ms: i64) -> bool {
        let clamped = offset_ms.clamp(LYRIC_OFFSET_MIN_MS, LYRIC_OFFSET_MAX_MS) as i32;
        let previous = self.lyric_offset_ms.swap(clamped, Ordering::SeqCst);
        let changed = previous != clamped;
        if changed {
            self.post_island(WM_APP_LYRIC_OFFSET, 0);
        }
        changed
    }

    fn toggle_island(&self) {
        if self.island_visible.load(Ordering::SeqCst) {
            self.island_visible.store(false, Ordering::SeqCst);
            self.post_island(WM_APP_HIDE, 0);
        } else {
            self.island_visible.store(true, Ordering::SeqCst);
            self.post_island(WM_APP_SHOW, 0);
        }
    }
}

struct SettingsPanel {
    window: LayeredWindow,
}

/// 设置面板控制器：跨线程持有窗口线程句柄，负责按需创建/显示/刷新/关闭。
#[derive(Clone)]
pub(crate) struct SettingsPanelHost {
    shared: Arc<PanelShared>,
    slot: Arc<Mutex<Option<SettingsPanel>>>,
}

impl SettingsPanelHost {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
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
        island_visible: Arc<AtomicBool>,
        data_dir: PathBuf,
        exit_requested: Arc<AtomicBool>,
    ) -> Self {
        Self {
            shared: Arc::new(PanelShared {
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
                island_visible,
                data_dir: Mutex::new(data_dir),
                show_exit: AtomicBool::new(false),
                exit_requested,
            }),
            slot: Arc::new(Mutex::new(None)),
        }
    }

    pub(crate) fn set_data_dir(&self, dir: PathBuf) {
        if let Ok(mut guard) = self.shared.data_dir.lock() {
            *guard = dir;
        }
        self.refresh();
    }

    /// 显示“退出 WinX”按钮（独立运行时开启；嵌入式调用时可隐藏）。
    pub(crate) fn set_standalone_mode(&self, enabled: bool) {
        self.shared.show_exit.store(enabled, Ordering::SeqCst);
        self.refresh();
    }

    /// 打开或重新显示设置面板；已存在窗口时仅投递显示消息。
    pub(crate) fn show(&self) -> Result<(), String> {
        let mut guard = self
            .slot
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(panel) = guard.as_ref() {
            if panel.window.is_running() && panel.window.post(WM_SETTINGS_SHOW, 0, 0) {
                return Ok(());
            }
        }
        if let Some(panel) = guard.take() {
            panel.window.shutdown();
        }
        let shared = Arc::clone(&self.shared);
        let window = LayeredWindow::spawn("winx-settings-ui", settings_spec(), move |_init| {
            Ok(SettingsPanelApp::new(shared))
        })
        .map_err(|error| format!("启动 WinX 设置面板失败：{error}"))?;
        if !window.post(WM_SETTINGS_SHOW, 0, 0) {
            window.shutdown();
            return Err("WinX 设置面板线程已退出".to_string());
        }
        *guard = Some(SettingsPanel { window });
        Ok(())
    }

    pub(crate) fn refresh(&self) {
        if let Ok(guard) = self.slot.lock() {
            if let Some(panel) = guard.as_ref() {
                let _ = panel.window.post(WM_SETTINGS_REFRESH, 0, 0);
            }
        }
    }

    pub(crate) fn shutdown(&self) {
        let panel = self.slot.lock().ok().and_then(|mut guard| guard.take());
        if let Some(panel) = panel {
            panel.window.shutdown();
        }
    }
}

fn settings_spec() -> WindowSpec {
    WindowSpec {
        class_name: CLASS_NAME,
        title: WINDOW_TITLE,
        initial_canvas: (CANVAS_W, CANVAS_H),
        click_through: false,
    }
}

fn offset_ratio(offset_ms: i64) -> f32 {
    let span = (LYRIC_OFFSET_MAX_MS - LYRIC_OFFSET_MIN_MS) as f32;
    ((offset_ms as f32 - LYRIC_OFFSET_MIN_MS as f32) / span).clamp(0.0, 1.0)
}

fn offset_from_x(x: f32) -> i64 {
    let ratio = ((x - OFFSET_TRACK_X) / OFFSET_TRACK_W).clamp(0.0, 1.0);
    let raw =
        LYRIC_OFFSET_MIN_MS as f32 + ratio * (LYRIC_OFFSET_MAX_MS - LYRIC_OFFSET_MIN_MS) as f32;
    // 按 50ms 步进吸附，便于对齐常见播放器延迟。
    ((raw / 50.0).round() as i64 * 50).clamp(LYRIC_OFFSET_MIN_MS, LYRIC_OFFSET_MAX_MS)
}

fn format_offset(offset_ms: i64) -> String {
    if offset_ms > 0 {
        format!("+{offset_ms} ms")
    } else {
        format!("{offset_ms} ms")
    }
}

struct SettingsPanelApp {
    shared: Arc<PanelShared>,
    hover: Option<PanelHit>,
    pressed: Option<PanelHit>,
    dragging_slider: bool,
    theme_version: u64,
    save_error: Option<String>,
}

impl SettingsPanelApp {
    fn new(shared: Arc<PanelShared>) -> Self {
        Self {
            shared,
            hover: None,
            pressed: None,
            dragging_slider: false,
            theme_version: theme::theme_version(),
            save_error: None,
        }
    }

    fn show_exit(&self) -> bool {
        self.shared.show_exit.load(Ordering::SeqCst)
    }

    fn hit_at(&self, x: f32, y: f32) -> Option<PanelHit> {
        hit_at(
            x,
            y,
            self.show_exit(),
            self.shared.quick_douyin.load(Ordering::SeqCst),
        )
    }

    fn sync_theme(&mut self) -> bool {
        let version = theme::theme_version();
        if version == self.theme_version {
            return false;
        }
        self.theme_version = version;
        true
    }

    fn apply_offset_x(&mut self, x: f32) {
        let offset = offset_from_x(x);
        if self.shared.set_offset(offset) {
            self.save_error = None;
        }
    }

    fn activate(&mut self, hit: PanelHit, env: &mut WindowEnv) {
        match hit {
            PanelHit::Close | PanelHit::ClosePanel => {
                env.hide_window();
            }
            PanelHit::Exit => {
                self.shared.exit_requested.store(true, Ordering::SeqCst);
                env.hide_window();
            }
            PanelHit::LyricsIsland | PanelHit::LyricsOverlay => {
                let mode = if hit == PanelHit::LyricsIsland {
                    LyricsDisplayMode::Island
                } else {
                    LyricsDisplayMode::Overlay
                };
                self.shared
                    .lyrics_display
                    .store(mode.to_u8(), Ordering::SeqCst);
                self.shared
                    .post_island(WM_APP_LYRICS_MODE, mode.to_u8() as usize);
                self.save_error = self.shared.save().err();
            }
            PanelHit::Fullscreen => {
                let next = !self.shared.hide_on_fullscreen.load(Ordering::SeqCst);
                self.shared.hide_on_fullscreen.store(next, Ordering::SeqCst);
                self.shared.post_island(WM_APP_DISPLAY_SETTINGS, 0);
                self.save_error = self.shared.save().err();
            }
            PanelHit::AudioSpectrum => {
                let next = !self.shared.show_audio_spectrum.load(Ordering::SeqCst);
                self.shared
                    .show_audio_spectrum
                    .store(next, Ordering::SeqCst);
                self.shared
                    .post_island(WM_APP_AUDIO_SPECTRUM, usize::from(next));
                self.save_error = self.shared.save().err();
            }
            PanelHit::Theme(mode) => {
                self.shared.theme_mode.store(mode.to_u8(), Ordering::SeqCst);
                crate::theme::set_theme_mode(mode.as_str());
                self.shared.post_island(WM_APP_THEME_REFRESH, 0);
                self.save_error = self.shared.save().err();
            }
            PanelHit::AutoStart => {
                let next = !self.shared.auto_start.load(Ordering::SeqCst);
                match super::platform::autostart::set_auto_start(next) {
                    Ok(()) => {
                        self.shared.auto_start.store(next, Ordering::SeqCst);
                        self.save_error = self.shared.save().err();
                    }
                    Err(error) => {
                        self.save_error = Some(error);
                    }
                }
            }
            PanelHit::AutoAvoid => {
                let next = !self.shared.auto_avoid.load(Ordering::SeqCst);
                self.shared.auto_avoid.store(next, Ordering::SeqCst);
                self.save_error = self.shared.save().err();
            }
            PanelHit::AvoidSensitivity(sensitivity) => {
                self.shared
                    .avoid_sensitivity
                    .store(sensitivity.to_u8(), Ordering::SeqCst);
                self.save_error = self.shared.save().err();
            }
            PanelHit::QuickDouyin => {
                let next = !self.shared.quick_douyin.load(Ordering::SeqCst);
                self.shared.quick_douyin.store(next, Ordering::SeqCst);
                if !next {
                    super::platform::douyin_window::close_quick_douyin_window();
                }
                self.save_error = self.shared.save().err();
            }
            PanelHit::OpenDouyin => {
                if self.shared.quick_douyin.load(Ordering::SeqCst) {
                    if let Err(error) = super::platform::douyin_window::open_quick_douyin_window() {
                        eprintln!("[winx] 打开抖音窗口失败：{error}");
                    }
                }
            }
            PanelHit::Monitor(choice) => {
                self.shared.monitor.store(choice.to_u8(), Ordering::SeqCst);
                self.shared.post_island(WM_APP_DISPLAY_SETTINGS, 0);
                self.save_error = self.shared.save().err();
            }
            PanelHit::OffsetMinus => {
                let current = self.shared.lyric_offset_ms.load(Ordering::SeqCst) as i64;
                self.shared.set_offset(current - 50);
                self.save_error = self.shared.save().err();
            }
            PanelHit::OffsetPlus => {
                let current = self.shared.lyric_offset_ms.load(Ordering::SeqCst) as i64;
                self.shared.set_offset(current + 50);
                self.save_error = self.shared.save().err();
            }
            PanelHit::OffsetReset => {
                self.shared.set_offset(0);
                self.save_error = self.shared.save().err();
            }
            PanelHit::OffsetSlider => {}
            PanelHit::ToggleIsland => {
                self.shared.toggle_island();
            }
        }
    }
}

impl LayeredApp for SettingsPanelApp {
    fn canvas_size(&self, _env: &WindowEnv) -> (f32, f32) {
        (CANVAS_W, CANVAS_H)
    }

    fn window_origin(&self, env: &WindowEnv, pixel_size: (i32, i32)) -> (i32, i32) {
        let work = env.work();
        let (width, height) = pixel_size;
        let x = work.left + ((work.right - work.left - width).max(0) / 2);
        let y = work.top + ((work.bottom - work.top - height).max(0) / 2);
        (x.max(work.left), y.max(work.top))
    }

    fn draw(&self, gfx: &Gfx) {
        let view = PanelView {
            light: theme::is_light(),
            lyrics: LyricsDisplayMode::from_u8(self.shared.lyrics_display.load(Ordering::SeqCst)),
            hide_on_fullscreen: self.shared.hide_on_fullscreen.load(Ordering::SeqCst),
            monitor: MonitorChoice::from_u8(self.shared.monitor.load(Ordering::SeqCst)),
            lyric_offset_ms: self.shared.lyric_offset_ms.load(Ordering::SeqCst) as i64,
            quick_douyin: self.shared.quick_douyin.load(Ordering::SeqCst),
            show_audio_spectrum: self.shared.show_audio_spectrum.load(Ordering::SeqCst),
            theme_mode: ThemeChoice::from_u8(self.shared.theme_mode.load(Ordering::SeqCst)),
            auto_start: self.shared.auto_start.load(Ordering::SeqCst),
            auto_avoid: self.shared.auto_avoid.load(Ordering::SeqCst),
            avoid_sensitivity: AvoidSensitivity::from_u8(
                self.shared.avoid_sensitivity.load(Ordering::SeqCst),
            ),
            island_visible: self.shared.island_visible.load(Ordering::SeqCst),
            hover: self.hover,
            pressed: self.pressed,
            show_exit: self.show_exit(),
            save_error: self.save_error.as_deref(),
            preview_mode: false,
        };
        draw::draw_panel(gfx, &view);
    }

    fn frame(&mut self, _env: &mut WindowEnv, _elapsed_ms: f64) -> bool {
        self.sync_theme();
        false
    }

    fn hit_test(&self, point: (f32, f32)) -> bool {
        CARD.contains(point.0, point.1)
    }

    fn cursor_hand(&self) -> bool {
        self.hover.is_some()
    }

    fn on_mouse_move(&mut self, env: &mut WindowEnv, point: (f32, f32)) {
        if self.dragging_slider {
            self.apply_offset_x(point.0);
            env.request_animation();
            return;
        }
        let hover = self.hit_at(point.0, point.1);
        if hover != self.hover {
            self.hover = hover;
            env.request_animation();
        }
    }

    fn on_mouse_leave(&mut self, env: &mut WindowEnv) {
        if !self.dragging_slider && self.hover.is_some() {
            self.hover = None;
            env.request_animation();
        }
    }

    fn on_mouse_down(&mut self, env: &mut WindowEnv, point: (f32, f32)) -> bool {
        let Some(hit) = self.hit_at(point.0, point.1) else {
            return false;
        };
        self.hover = Some(hit);
        self.pressed = Some(hit);
        if hit == PanelHit::OffsetSlider {
            self.dragging_slider = true;
            self.apply_offset_x(point.0);
        }
        env.request_animation();
        true
    }

    fn on_mouse_up(&mut self, env: &mut WindowEnv, point: (f32, f32)) {
        if self.dragging_slider {
            self.apply_offset_x(point.0);
            self.dragging_slider = false;
            self.pressed = None;
            self.save_error = self.shared.save().err();
            env.request_animation();
            return;
        }
        let hit = self.hit_at(point.0, point.1);
        let pressed = self.pressed.take();
        if let (Some(pressed), Some(hit)) = (pressed, hit) {
            if pressed == hit {
                self.activate(hit, env);
            }
        }
        self.hover = self.hit_at(point.0, point.1);
        if env.is_visible() {
            env.request_animation();
        }
    }

    fn on_right_click(&mut self, env: &mut WindowEnv, _point: (f32, f32)) {
        env.hide_window();
    }

    fn on_capture_changed(&mut self, env: &mut WindowEnv) {
        if self.dragging_slider {
            self.dragging_slider = false;
            self.save_error = self.shared.save().err();
        }
        self.pressed = None;
        if env.is_visible() {
            env.request_animation();
        }
    }

    fn on_timer(&mut self, env: &mut WindowEnv, id: usize, _elapsed_ms: f64) {
        if id != TIMER_THEME_ID {
            return;
        }
        theme::refresh_system_theme();
        if self.sync_theme() {
            env.request_animation();
        }
    }

    fn on_message(
        &mut self,
        env: &mut WindowEnv,
        msg: u32,
        _wparam: usize,
        _lparam: isize,
    ) -> Option<isize> {
        match msg {
            WM_SETTINGS_SHOW => {
                self.sync_theme();
                env.refresh_monitor();
                env.ensure_timer(TIMER_THEME_ID, TIMER_THEME_INTERVAL);
                env.request_show();
                env.request_animation();
                Some(0)
            }
            WM_SETTINGS_REFRESH => {
                self.sync_theme();
                if env.is_visible() {
                    env.request_animation();
                }
                Some(0)
            }
            WM_SETTINGS_HIDE => {
                env.hide_window();
                Some(0)
            }
            _ => None,
        }
    }

    fn on_close(&mut self, env: &mut WindowEnv) {
        env.hide_window();
    }
}

struct PanelView<'a> {
    light: bool,
    lyrics: LyricsDisplayMode,
    hide_on_fullscreen: bool,
    monitor: MonitorChoice,
    lyric_offset_ms: i64,
    quick_douyin: bool,
    show_audio_spectrum: bool,
    theme_mode: ThemeChoice,
    auto_start: bool,
    auto_avoid: bool,
    avoid_sensitivity: AvoidSensitivity,
    island_visible: bool,
    hover: Option<PanelHit>,
    pressed: Option<PanelHit>,
    show_exit: bool,
    save_error: Option<&'a str>,
    preview_mode: bool,
}

/// 离屏渲染独立设置面板预览（不创建窗口）。
pub(crate) fn render_preview_png(path: &Path, scale: f32, light: bool) -> Result<(), String> {
    let scale = scale.clamp(0.75, 3.0);
    let pixel_width = (CANVAS_W * scale).round().max(1.0) as u32;
    let pixel_height = (CANVAS_H * scale).round().max(1.0) as u32;
    winx_ui::render_to_png(path, pixel_width, pixel_height, 96.0 * scale, |gfx| {
        gfx.clear(if light {
            Color::rgb(0xEDE6DB)
        } else {
            Color::rgb(0x1D1813)
        });
        let view = PanelView {
            light,
            lyrics: LyricsDisplayMode::Island,
            hide_on_fullscreen: true,
            monitor: MonitorChoice::Cursor,
            lyric_offset_ms: 200,
            quick_douyin: true,
            show_audio_spectrum: true,
            theme_mode: ThemeChoice::System,
            auto_start: false,
            auto_avoid: true,
            avoid_sensitivity: AvoidSensitivity::Standard,
            island_visible: true,
            hover: Some(PanelHit::LyricsIsland),
            pressed: None,
            show_exit: true,
            save_error: None,
            preview_mode: true,
        };
        draw::draw_panel(gfx, &view);
    })
}

#[cfg(test)]
mod tests;

mod draw;
