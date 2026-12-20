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
use super::icons::{draw_icon, Icon};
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
                match super::autostart::set_auto_start(next) {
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
                    super::douyin_window::close_quick_douyin_window();
                }
                self.save_error = self.shared.save().err();
            }
            PanelHit::OpenDouyin => {
                if self.shared.quick_douyin.load(Ordering::SeqCst) {
                    if let Err(error) = super::douyin_window::open_quick_douyin_window() {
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
        draw_panel(gfx, &view);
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

fn error_color(light: bool) -> Color {
    if light {
        Color::rgb(0xDC2626)
    } else {
        Color::rgb(0xF87171)
    }
}

fn draw_panel(gfx: &Gfx, view: &PanelView<'_>) {
    let light = view.light;
    let palette = theme::palette(light);
    let accent = palette.lyric;

    gfx.draw_soft_shadow(CARD, 24.0, 28.0, 9.0, 0.32 * palette.shadow_scale);
    gfx.fill_surface_round_rect_tone(CARD, 24.0, 0.965, palette.surface());
    gfx.stroke_round_rect(CARD.inset(0.5, 0.5), 23.5, palette.overlay(0.13), 1.0);
    gfx.stroke_round_rect(CARD.inset(1.3, 1.3), 22.7, palette.overlay(0.04), 1.0);

    // 头部：品牌块 + 标题 + 关闭按钮。
    let logo = Rect::new(36.0, 28.0, 38.0, 38.0);
    gfx.glow_tinted(
        logo.x + logo.w * 0.5,
        logo.y + logo.h * 0.5,
        30.0,
        24.0,
        Color::rgb(0xC8812D),
        if light { 0.22 } else { 0.42 },
    );
    gfx.fill_accent_round_rect(logo, 13.0, 1.0);
    draw_icon(
        gfx,
        Icon::Sparkle,
        logo.inset(8.0, 8.0),
        Color::rgb(0xFFFFFF),
    );

    gfx.text(
        "WinX 设置",
        Font::TitleLarge,
        Rect::new(86.0, 25.0, 260.0, 24.0),
        palette.text_primary,
        TextAlign::Left,
        VAlign::Center,
    );
    gfx.text(
        concat!(
            "Windows 灵动岛 · 原生设置面板 · v",
            env!("CARGO_PKG_VERSION")
        ),
        Font::Caption,
        Rect::new(86.0, 47.0, 370.0, 16.0),
        palette.text_secondary,
        TextAlign::Left,
        VAlign::Center,
    );

    if view.hover == Some(PanelHit::Close) || view.pressed == Some(PanelHit::Close) {
        gfx.fill_round_rect(CLOSE_RECT, 8.0, palette.overlay(0.08));
    }
    let close_inset = CLOSE_RECT.inset(8.5, 8.5);
    gfx.line(
        close_inset.x,
        close_inset.y,
        close_inset.right(),
        close_inset.bottom(),
        palette.icon,
        1.7,
    );
    gfx.line(
        close_inset.right(),
        close_inset.y,
        close_inset.x,
        close_inset.bottom(),
        palette.icon,
        1.7,
    );

    gfx.line(36.0, 74.0, 464.0, 74.0, palette.overlay(0.08), 1.0);

    // 歌词显示位置。
    draw_section_label(
        gfx,
        palette,
        Rect::new(36.0, 80.0, 200.0, 20.0),
        Rect::new(36.0, 100.0, 200.0, 16.0),
        "歌词显示位置",
        "灵动岛内或独立歌词胶囊",
    );
    gfx.fill_round_rect(
        Rect::new(264.0, 80.0, 200.0, 34.0),
        11.0,
        palette.overlay(0.06),
    );
    gfx.stroke_round_rect(
        Rect::new(264.5, 80.5, 199.0, 33.0),
        10.5,
        palette.overlay(0.07),
        1.0,
    );
    draw_segment(
        gfx,
        palette,
        LYRICS_ISLAND_RECT,
        "灵动岛内",
        view.lyrics == LyricsDisplayMode::Island,
        view.hover == Some(PanelHit::LyricsIsland),
        view.pressed == Some(PanelHit::LyricsIsland),
    );
    draw_segment(
        gfx,
        palette,
        LYRICS_OVERLAY_RECT,
        "独立歌词胶囊",
        view.lyrics == LyricsDisplayMode::Overlay,
        view.hover == Some(PanelHit::LyricsOverlay),
        view.pressed == Some(PanelHit::LyricsOverlay),
    );

    // 全屏自动隐藏。
    draw_section_label(
        gfx,
        palette,
        Rect::new(36.0, 128.0, 260.0, 20.0),
        Rect::new(36.0, 148.0, 320.0, 16.0),
        "全屏时自动隐藏",
        "全屏应用、游戏或演示时自动避让",
    );
    let switch_track = Rect::new(414.0, 132.0, 42.0, 24.0);
    if view.hover == Some(PanelHit::Fullscreen) || view.pressed == Some(PanelHit::Fullscreen) {
        gfx.fill_round_rect(FULLSCREEN_SWITCH_RECT, 14.0, palette.overlay(0.05));
    }
    if view.hide_on_fullscreen {
        gfx.fill_accent_round_rect(switch_track, 12.0, 1.0);
    } else {
        gfx.fill_round_rect(switch_track, 12.0, palette.overlay(0.14));
        gfx.stroke_round_rect(
            switch_track.inset(0.5, 0.5),
            11.5,
            palette.overlay(0.10),
            1.0,
        );
    }
    let knob_x = if view.hide_on_fullscreen {
        switch_track.x + switch_track.w - 21.0
    } else {
        switch_track.x + 3.0
    };
    let knob = Rect::new(knob_x, switch_track.y + 3.0, 18.0, 18.0);
    gfx.fill_round_rect(knob, 9.0, Color::rgb(0xFFFFFF));
    gfx.stroke_round_rect(knob, 9.0, Color::rgba(0x000000, 0.10), 0.8);

    gfx.line(36.0, 172.0, 464.0, 172.0, palette.overlay(0.07), 1.0);

    // 真实音频频谱（默认开启）：展开媒体面板右侧与歌词胶囊内显示跳动频谱。
    draw_section_label(
        gfx,
        palette,
        Rect::new(36.0, 182.0, 260.0, 20.0),
        Rect::new(36.0, 202.0, 360.0, 16.0),
        "音频频谱",
        "展开媒体面板和歌词胶囊右侧显示真实跳动频谱（默认开启）",
    );
    let spectrum_track = Rect::new(414.0, 186.0, 42.0, 24.0);
    if view.hover == Some(PanelHit::AudioSpectrum) || view.pressed == Some(PanelHit::AudioSpectrum)
    {
        gfx.fill_round_rect(AUDIO_SPECTRUM_SWITCH_RECT, 14.0, palette.overlay(0.05));
    }
    if view.show_audio_spectrum {
        gfx.fill_accent_round_rect(spectrum_track, 12.0, 1.0);
    } else {
        gfx.fill_round_rect(spectrum_track, 12.0, palette.overlay(0.14));
        gfx.stroke_round_rect(
            spectrum_track.inset(0.5, 0.5),
            11.5,
            palette.overlay(0.10),
            1.0,
        );
    }
    let spectrum_knob_x = if view.show_audio_spectrum {
        spectrum_track.x + spectrum_track.w - 21.0
    } else {
        spectrum_track.x + 3.0
    };
    let spectrum_knob = Rect::new(spectrum_knob_x, spectrum_track.y + 3.0, 18.0, 18.0);
    gfx.fill_round_rect(spectrum_knob, 9.0, Color::rgb(0xFFFFFF));
    gfx.stroke_round_rect(spectrum_knob, 9.0, Color::rgba(0x000000, 0.10), 0.8);

    gfx.line(36.0, 226.0, 464.0, 226.0, palette.overlay(0.07), 1.0);

    // 主题模式（跟随系统 / 浅色 / 深色）。
    draw_section_label(
        gfx,
        palette,
        Rect::new(36.0, 234.0, 200.0, 20.0),
        Rect::new(36.0, 252.0, 226.0, 16.0),
        "主题模式",
        "跟随系统或固定浅色 / 深色主题",
    );
    gfx.fill_round_rect(
        Rect::new(264.0, 232.0, 200.0, 34.0),
        11.0,
        palette.overlay(0.06),
    );
    gfx.stroke_round_rect(
        Rect::new(264.5, 232.5, 199.0, 33.0),
        10.5,
        palette.overlay(0.07),
        1.0,
    );
    for (rect, mode, label) in [
        (THEME_SYSTEM_RECT, ThemeChoice::System, "系统"),
        (THEME_LIGHT_RECT, ThemeChoice::Light, "浅色"),
        (THEME_DARK_RECT, ThemeChoice::Dark, "深色"),
    ] {
        draw_segment(
            gfx,
            palette,
            rect,
            label,
            view.theme_mode == mode,
            view.hover == Some(PanelHit::Theme(mode)),
            view.pressed == Some(PanelHit::Theme(mode)),
        );
    }

    gfx.line(36.0, 274.0, 464.0, 274.0, palette.overlay(0.07), 1.0);

    // 开机自动启动。
    draw_section_label(
        gfx,
        palette,
        Rect::new(36.0, 282.0, 260.0, 20.0),
        Rect::new(36.0, 300.0, 360.0, 16.0),
        "开机自动启动",
        "登录 Windows 后自动启动 WinX（当前用户启动项）",
    );
    let auto_start_track = Rect::new(414.0, 286.0, 42.0, 24.0);
    if view.hover == Some(PanelHit::AutoStart) || view.pressed == Some(PanelHit::AutoStart) {
        gfx.fill_round_rect(AUTO_START_SWITCH_RECT, 14.0, palette.overlay(0.05));
    }
    if view.auto_start {
        gfx.fill_accent_round_rect(auto_start_track, 12.0, 1.0);
    } else {
        gfx.fill_round_rect(auto_start_track, 12.0, palette.overlay(0.14));
        gfx.stroke_round_rect(
            auto_start_track.inset(0.5, 0.5),
            11.5,
            palette.overlay(0.10),
            1.0,
        );
    }
    let auto_start_knob_x = if view.auto_start {
        auto_start_track.x + auto_start_track.w - 21.0
    } else {
        auto_start_track.x + 3.0
    };
    let auto_start_knob = Rect::new(auto_start_knob_x, auto_start_track.y + 3.0, 18.0, 18.0);
    gfx.fill_round_rect(auto_start_knob, 9.0, Color::rgb(0xFFFFFF));
    gfx.stroke_round_rect(auto_start_knob, 9.0, Color::rgba(0x000000, 0.10), 0.8);

    gfx.line(36.0, 326.0, 464.0, 326.0, palette.overlay(0.07), 1.0);

    // 鼠标自动避让：靠近向上收缩保留极小边界；灵敏度可选近/中/远触发距离。
    draw_section_label(
        gfx,
        palette,
        Rect::new(36.0, 334.0, 196.0, 20.0),
        Rect::new(36.0, 352.0, 196.0, 16.0),
        "鼠标自动避让",
        "靠近上收 · 边界上推唤出",
    );
    gfx.fill_round_rect(
        Rect::new(236.0, 332.0, 158.0, 34.0),
        11.0,
        palette.overlay(0.06),
    );
    gfx.stroke_round_rect(
        Rect::new(236.5, 332.5, 157.0, 33.0),
        10.5,
        palette.overlay(0.07),
        1.0,
    );
    for (rect, sensitivity, label) in [
        (AVOID_NEAR_RECT, AvoidSensitivity::Near, "近"),
        (AVOID_STANDARD_RECT, AvoidSensitivity::Standard, "中"),
        (AVOID_FAR_RECT, AvoidSensitivity::Far, "远"),
    ] {
        draw_segment(
            gfx,
            palette,
            rect,
            label,
            view.avoid_sensitivity == sensitivity,
            view.hover == Some(PanelHit::AvoidSensitivity(sensitivity)),
            view.pressed == Some(PanelHit::AvoidSensitivity(sensitivity)),
        );
    }
    let auto_avoid_track = Rect::new(414.0, 336.0, 42.0, 24.0);
    if view.hover == Some(PanelHit::AutoAvoid) || view.pressed == Some(PanelHit::AutoAvoid) {
        gfx.fill_round_rect(AUTO_AVOID_SWITCH_RECT, 14.0, palette.overlay(0.05));
    }
    if view.auto_avoid {
        gfx.fill_accent_round_rect(auto_avoid_track, 12.0, 1.0);
    } else {
        gfx.fill_round_rect(auto_avoid_track, 12.0, palette.overlay(0.14));
        gfx.stroke_round_rect(
            auto_avoid_track.inset(0.5, 0.5),
            11.5,
            palette.overlay(0.10),
            1.0,
        );
    }
    let auto_avoid_knob_x = if view.auto_avoid {
        auto_avoid_track.x + auto_avoid_track.w - 21.0
    } else {
        auto_avoid_track.x + 3.0
    };
    let auto_avoid_knob = Rect::new(auto_avoid_knob_x, auto_avoid_track.y + 3.0, 18.0, 18.0);
    gfx.fill_round_rect(auto_avoid_knob, 9.0, Color::rgb(0xFFFFFF));
    gfx.stroke_round_rect(auto_avoid_knob, 9.0, Color::rgba(0x000000, 0.10), 0.8);

    gfx.line(36.0, 376.0, 464.0, 376.0, palette.overlay(0.07), 1.0);

    // 停靠显示器。
    draw_section_label(
        gfx,
        palette,
        Rect::new(36.0, 384.0, 240.0, 20.0),
        Rect::new(36.0, 404.0, 360.0, 16.0),
        "停靠显示器",
        "多屏时固定停靠，或跟随鼠标所在屏幕",
    );
    for choice in MONITOR_OPTIONS {
        let rect = monitor_rect(choice);
        draw_chip(
            gfx,
            palette,
            rect,
            monitor_label(choice),
            view.monitor == choice,
            view.hover == Some(PanelHit::Monitor(choice)),
            view.pressed == Some(PanelHit::Monitor(choice)),
        );
    }

    gfx.line(36.0, 462.0, 464.0, 462.0, palette.overlay(0.07), 1.0);

    // 歌词偏移校准。
    gfx.text(
        "歌词偏移校准",
        Font::Emphasis,
        Rect::new(36.0, 472.0, 200.0, 20.0),
        palette.text_primary,
        TextAlign::Left,
        VAlign::Center,
    );
    draw_right_text(
        gfx,
        &format_offset(view.lyric_offset_ms),
        Font::Emphasis,
        Rect::new(300.0, 472.0, 164.0, 20.0),
        accent,
    );

    draw_small_button(
        gfx,
        palette,
        OFFSET_MINUS_RECT,
        "−50",
        view.hover == Some(PanelHit::OffsetMinus),
        view.pressed == Some(PanelHit::OffsetMinus),
    );
    draw_small_button(
        gfx,
        palette,
        OFFSET_PLUS_RECT,
        "+50",
        view.hover == Some(PanelHit::OffsetPlus),
        view.pressed == Some(PanelHit::OffsetPlus),
    );
    draw_small_button(
        gfx,
        palette,
        OFFSET_RESET_RECT,
        "重置",
        view.hover == Some(PanelHit::OffsetReset),
        view.pressed == Some(PanelHit::OffsetReset),
    );

    let track = Rect::new(OFFSET_TRACK_X, OFFSET_TRACK_Y - 2.0, OFFSET_TRACK_W, 4.0);
    gfx.fill_round_rect(track, 2.0, palette.overlay(0.14));
    let center_x = OFFSET_TRACK_X + OFFSET_TRACK_W * 0.5;
    let thumb_x = OFFSET_TRACK_X + offset_ratio(view.lyric_offset_ms) * OFFSET_TRACK_W;
    let active_left = thumb_x.min(center_x);
    let active_right = thumb_x.max(center_x);
    if active_right - active_left > 1.0 {
        gfx.fill_accent_round_rect(
            Rect::new(active_left, track.y, active_right - active_left, track.h),
            2.0,
            0.95,
        );
    }
    gfx.line(
        center_x,
        OFFSET_TRACK_Y - 5.0,
        center_x,
        OFFSET_TRACK_Y + 5.0,
        palette.overlay(0.22),
        1.0,
    );
    let thumb = Rect::new(thumb_x - 7.5, OFFSET_TRACK_Y - 7.5, 15.0, 15.0);
    gfx.draw_soft_shadow(thumb, 7.5, 4.0, 1.5, 0.20 * palette.shadow_scale);
    gfx.fill_round_rect(thumb, 7.5, Color::rgb(0xFFFFFF));
    gfx.stroke_round_rect(thumb, 7.5, accent, 1.6);

    gfx.text(
        "范围 -5000 ~ +5000 ms · 正值歌词提前，负值延后",
        Font::Caption,
        Rect::new(36.0, 540.0, 428.0, 16.0),
        palette.text_secondary,
        TextAlign::Left,
        VAlign::Center,
    );

    gfx.line(36.0, 564.0, 464.0, 564.0, palette.overlay(0.07), 1.0);

    // 快捷刷抖音（可选功能，默认关闭）。
    draw_section_label(
        gfx,
        palette,
        Rect::new(36.0, 572.0, 260.0, 20.0),
        Rect::new(36.0, 592.0, 360.0, 16.0),
        "快捷刷抖音",
        "可选功能，默认关闭；开启后快速打开应用内抖音窗口",
    );
    let quick_track = Rect::new(414.0, 576.0, 42.0, 24.0);
    if view.hover == Some(PanelHit::QuickDouyin) || view.pressed == Some(PanelHit::QuickDouyin) {
        gfx.fill_round_rect(QUICK_DOUYIN_SWITCH_RECT, 14.0, palette.overlay(0.05));
    }
    if view.quick_douyin {
        gfx.fill_accent_round_rect(quick_track, 12.0, 1.0);
    } else {
        gfx.fill_round_rect(quick_track, 12.0, palette.overlay(0.14));
        gfx.stroke_round_rect(
            quick_track.inset(0.5, 0.5),
            11.5,
            palette.overlay(0.10),
            1.0,
        );
    }
    let quick_knob_x = if view.quick_douyin {
        quick_track.x + quick_track.w - 21.0
    } else {
        quick_track.x + 3.0
    };
    let quick_knob = Rect::new(quick_knob_x, quick_track.y + 3.0, 18.0, 18.0);
    gfx.fill_round_rect(quick_knob, 9.0, Color::rgb(0xFFFFFF));
    gfx.stroke_round_rect(quick_knob, 9.0, Color::rgba(0x000000, 0.10), 0.8);

    gfx.line(36.0, 614.0, 464.0, 614.0, palette.overlay(0.07), 1.0);

    if let Some(error) = view.save_error {
        gfx.text(
            &format!("设置保存失败：{error}"),
            Font::Caption,
            Rect::new(36.0, 626.0, 428.0, 16.0),
            error_color(light),
            TextAlign::Left,
            VAlign::Center,
        );
    } else {
        gfx.fill_round_rect(Rect::new(36.0, 625.0, 6.0, 6.0), 3.0, accent);
        gfx.text(
            "显隐：Ctrl+Alt+Q / 顶部中央悬停唤出 · 右键打开设置",
            Font::Caption,
            Rect::new(48.0, 620.0, 416.0, 14.0),
            palette.text_secondary,
            TextAlign::Left,
            VAlign::Center,
        );
        gfx.fill_round_rect(Rect::new(36.0, 641.0, 6.0, 6.0), 3.0, accent);
        gfx.text(
            "媒体源优先：酷狗 / 网易云音乐 / QQ 音乐 高于其它媒体",
            Font::Caption,
            Rect::new(48.0, 636.0, 416.0, 14.0),
            palette.text_secondary,
            TextAlign::Left,
            VAlign::Center,
        );
    }

    // 底部按钮：按灵动岛当前显隐状态切换文案与动作。
    let primary_hover = view.hover == Some(PanelHit::ToggleIsland);
    let toggle_label = if view.island_visible {
        "隐藏灵动岛"
    } else {
        "显示灵动岛"
    };
    draw_primary_button(
        gfx,
        TOGGLE_ISLAND_RECT,
        toggle_label,
        primary_hover,
        view.pressed == Some(PanelHit::ToggleIsland),
    );
    draw_secondary_button(
        gfx,
        palette,
        CLOSE_PANEL_RECT,
        "关闭面板",
        view.hover == Some(PanelHit::ClosePanel),
        view.pressed == Some(PanelHit::ClosePanel),
    );
    if view.show_exit {
        draw_danger_button(
            gfx,
            palette,
            EXIT_RECT,
            "退出 WinX",
            view.hover == Some(PanelHit::Exit),
            view.pressed == Some(PanelHit::Exit),
        );
    }
    if view.quick_douyin {
        draw_secondary_button(
            gfx,
            palette,
            OPEN_DOUYIN_RECT,
            "刷抖音",
            view.hover == Some(PanelHit::OpenDouyin),
            view.pressed == Some(PanelHit::OpenDouyin),
        );
    } else if view.preview_mode && !view.show_exit {
        draw_right_text(
            gfx,
            "WinX",
            Font::Caption,
            Rect::new(360.0, 678.0, 104.0, 20.0),
            palette.text_secondary,
        );
    }
}

fn draw_right_text(gfx: &Gfx, text: &str, font: Font, rect: Rect, color: Color) {
    let width = gfx.text_width(text, font);
    gfx.text(
        text,
        font,
        Rect::new(rect.right() - width, rect.y, width.max(1.0), rect.h),
        color,
        TextAlign::Left,
        VAlign::Center,
    );
}

fn draw_section_label(
    gfx: &Gfx,
    palette: theme::Palette,
    label_rect: Rect,
    hint_rect: Rect,
    label: &str,
    hint: &str,
) {
    gfx.text(
        label,
        Font::Emphasis,
        label_rect,
        palette.text_primary,
        TextAlign::Left,
        VAlign::Center,
    );
    gfx.text(
        hint,
        Font::Caption,
        hint_rect,
        palette.text_secondary,
        TextAlign::Left,
        VAlign::Center,
    );
}

fn draw_segment(
    gfx: &Gfx,
    palette: theme::Palette,
    rect: Rect,
    label: &str,
    selected: bool,
    hovered: bool,
    pressed: bool,
) {
    if selected {
        gfx.fill_accent_round_rect(rect, 8.0, if pressed { 0.82 } else { 0.96 });
    } else if hovered || pressed {
        gfx.fill_round_rect(
            rect,
            8.0,
            palette.overlay(if pressed { 0.11 } else { 0.06 }),
        );
    }
    let text_color = if selected {
        Color::rgb(0xFFFFFF)
    } else if hovered {
        palette.text_primary
    } else {
        palette.text_secondary
    };
    gfx.text(
        label,
        Font::Label,
        rect,
        text_color,
        TextAlign::Center,
        VAlign::Center,
    );
}

fn draw_chip(
    gfx: &Gfx,
    palette: theme::Palette,
    rect: Rect,
    label: &str,
    selected: bool,
    hovered: bool,
    pressed: bool,
) {
    if selected {
        gfx.fill_accent_round_rect(rect, 9.0, if pressed { 0.82 } else { 0.96 });
    } else {
        gfx.fill_round_rect(
            rect,
            9.0,
            palette.overlay(if pressed {
                0.12
            } else if hovered {
                0.075
            } else {
                0.045
            }),
        );
        gfx.stroke_round_rect(rect.inset(0.5, 0.5), 8.5, palette.overlay(0.07), 1.0);
    }
    let text_color = if selected {
        Color::rgb(0xFFFFFF)
    } else if hovered {
        palette.text_primary
    } else {
        palette.text_secondary
    };
    gfx.text(
        label,
        Font::Label,
        rect,
        text_color,
        TextAlign::Center,
        VAlign::Center,
    );
}

fn draw_small_button(
    gfx: &Gfx,
    palette: theme::Palette,
    rect: Rect,
    label: &str,
    hovered: bool,
    pressed: bool,
) {
    gfx.fill_round_rect(
        rect,
        9.0,
        palette.overlay(if pressed {
            0.13
        } else if hovered {
            0.09
        } else {
            0.06
        }),
    );
    gfx.stroke_round_rect(rect.inset(0.5, 0.5), 8.5, palette.overlay(0.07), 1.0);
    gfx.text(
        label,
        Font::Label,
        rect,
        palette.text_primary,
        TextAlign::Center,
        VAlign::Center,
    );
}

fn draw_primary_button(gfx: &Gfx, rect: Rect, label: &str, hovered: bool, pressed: bool) {
    let opacity = if pressed {
        0.82
    } else if hovered {
        1.0
    } else {
        0.94
    };
    gfx.fill_accent_round_rect(rect, 11.0, opacity);
    gfx.text(
        label,
        Font::Label,
        rect,
        Color::rgb(0xFFFFFF),
        TextAlign::Center,
        VAlign::Center,
    );
}

fn draw_secondary_button(
    gfx: &Gfx,
    palette: theme::Palette,
    rect: Rect,
    label: &str,
    hovered: bool,
    pressed: bool,
) {
    gfx.fill_round_rect(
        rect,
        11.0,
        palette.overlay(if pressed {
            0.12
        } else if hovered {
            0.08
        } else {
            0.055
        }),
    );
    gfx.stroke_round_rect(
        rect.inset(0.5, 0.5),
        10.5,
        palette.overlay(if hovered { 0.14 } else { 0.09 }),
        1.0,
    );
    gfx.text(
        label,
        Font::Label,
        rect,
        palette.text_primary,
        TextAlign::Center,
        VAlign::Center,
    );
}

fn draw_danger_button(
    gfx: &Gfx,
    palette: theme::Palette,
    rect: Rect,
    label: &str,
    hovered: bool,
    pressed: bool,
) {
    gfx.fill_round_rect(
        rect,
        11.0,
        palette.overlay(if pressed {
            0.12
        } else if hovered {
            0.075
        } else {
            0.045
        }),
    );
    gfx.stroke_round_rect(
        rect.inset(0.5, 0.5),
        10.5,
        error_color(palette.light).with_alpha(if hovered { 0.45 } else { 0.22 }),
        1.0,
    );
    gfx.text(
        label,
        Font::Label,
        rect,
        error_color(palette.light),
        TextAlign::Center,
        VAlign::Center,
    );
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
        draw_panel(gfx, &view);
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hit_test_covers_panel_controls_and_rejects_outside() {
        assert_eq!(
            hit_at(CLOSE_RECT.x + 4.0, CLOSE_RECT.y + 4.0, true, true),
            Some(PanelHit::Close)
        );
        assert_eq!(
            hit_at(
                LYRICS_ISLAND_RECT.x + 4.0,
                LYRICS_ISLAND_RECT.y + 4.0,
                true,
                true
            ),
            Some(PanelHit::LyricsIsland)
        );
        assert_eq!(
            hit_at(
                LYRICS_OVERLAY_RECT.x + 4.0,
                LYRICS_OVERLAY_RECT.y + 4.0,
                true,
                true
            ),
            Some(PanelHit::LyricsOverlay)
        );
        assert_eq!(
            hit_at(
                FULLSCREEN_SWITCH_RECT.x + 4.0,
                FULLSCREEN_SWITCH_RECT.y + 4.0,
                true,
                true
            ),
            Some(PanelHit::Fullscreen)
        );
        assert_eq!(
            hit_at(
                AUDIO_SPECTRUM_SWITCH_RECT.x + 4.0,
                AUDIO_SPECTRUM_SWITCH_RECT.y + 4.0,
                true,
                true
            ),
            Some(PanelHit::AudioSpectrum)
        );
        assert_eq!(
            hit_at(
                THEME_SYSTEM_RECT.x + 4.0,
                THEME_SYSTEM_RECT.y + 4.0,
                true,
                true
            ),
            Some(PanelHit::Theme(ThemeChoice::System))
        );
        assert_eq!(
            hit_at(
                THEME_LIGHT_RECT.x + 4.0,
                THEME_LIGHT_RECT.y + 4.0,
                true,
                true
            ),
            Some(PanelHit::Theme(ThemeChoice::Light))
        );
        assert_eq!(
            hit_at(
                AUTO_START_SWITCH_RECT.x + 4.0,
                AUTO_START_SWITCH_RECT.y + 4.0,
                true,
                true
            ),
            Some(PanelHit::AutoStart)
        );
        assert_eq!(
            hit_at(
                AUTO_AVOID_SWITCH_RECT.x + 4.0,
                AUTO_AVOID_SWITCH_RECT.y + 4.0,
                true,
                true
            ),
            Some(PanelHit::AutoAvoid)
        );
        assert_eq!(
            hit_at(AVOID_NEAR_RECT.x + 4.0, AVOID_NEAR_RECT.y + 4.0, true, true),
            Some(PanelHit::AvoidSensitivity(AvoidSensitivity::Near))
        );
        assert_eq!(
            hit_at(
                AVOID_STANDARD_RECT.x + 4.0,
                AVOID_STANDARD_RECT.y + 4.0,
                true,
                true
            ),
            Some(PanelHit::AvoidSensitivity(AvoidSensitivity::Standard))
        );
        assert_eq!(
            hit_at(AVOID_FAR_RECT.x + 4.0, AVOID_FAR_RECT.y + 4.0, true, true),
            Some(PanelHit::AvoidSensitivity(AvoidSensitivity::Far))
        );
        assert_eq!(
            hit_at(
                QUICK_DOUYIN_SWITCH_RECT.x + 4.0,
                QUICK_DOUYIN_SWITCH_RECT.y + 4.0,
                true,
                true
            ),
            Some(PanelHit::QuickDouyin)
        );
        let primary = monitor_rect(MonitorChoice::Primary);
        assert_eq!(
            hit_at(primary.x + 4.0, primary.y + 4.0, true, true),
            Some(PanelHit::Monitor(MonitorChoice::Primary))
        );
        assert_eq!(
            hit_at(
                OFFSET_MINUS_RECT.x + 4.0,
                OFFSET_MINUS_RECT.y + 4.0,
                true,
                true
            ),
            Some(PanelHit::OffsetMinus)
        );
        assert_eq!(
            hit_at(OFFSET_TRACK_X + 10.0, OFFSET_TRACK_Y, true, true),
            Some(PanelHit::OffsetSlider)
        );
        assert_eq!(
            hit_at(
                OFFSET_PLUS_RECT.x + 4.0,
                OFFSET_PLUS_RECT.y + 4.0,
                true,
                true
            ),
            Some(PanelHit::OffsetPlus)
        );
        assert_eq!(
            hit_at(
                OFFSET_RESET_RECT.x + 4.0,
                OFFSET_RESET_RECT.y + 4.0,
                true,
                true
            ),
            Some(PanelHit::OffsetReset)
        );
        assert_eq!(
            hit_at(
                TOGGLE_ISLAND_RECT.x + 4.0,
                TOGGLE_ISLAND_RECT.y + 4.0,
                true,
                true
            ),
            Some(PanelHit::ToggleIsland)
        );
        assert_eq!(
            hit_at(
                OPEN_DOUYIN_RECT.x + 4.0,
                OPEN_DOUYIN_RECT.y + 4.0,
                true,
                true
            ),
            Some(PanelHit::OpenDouyin)
        );
        // 快捷刷抖音关闭时不显示按钮，命中测试也不应响应。
        assert_eq!(
            hit_at(
                OPEN_DOUYIN_RECT.x + 4.0,
                OPEN_DOUYIN_RECT.y + 4.0,
                true,
                false
            ),
            None
        );
        assert_eq!(
            hit_at(
                CLOSE_PANEL_RECT.x + 4.0,
                CLOSE_PANEL_RECT.y + 4.0,
                true,
                true
            ),
            Some(PanelHit::ClosePanel)
        );
        assert_eq!(
            hit_at(EXIT_RECT.x + 4.0, EXIT_RECT.y + 4.0, true, true),
            Some(PanelHit::Exit)
        );
        // 隐藏退出按钮时命中测试也不应响应。
        assert_eq!(
            hit_at(EXIT_RECT.x + 4.0, EXIT_RECT.y + 4.0, false, true),
            None
        );
        assert_eq!(hit_at(1.0, 1.0, true, true), None);
        assert_eq!(hit_at(CARD.right() + 4.0, 200.0, true, true), None);
    }

    #[test]
    fn slider_maps_between_offset_bounds_and_snaps_to_50ms() {
        assert_eq!(offset_from_x(OFFSET_TRACK_X), LYRIC_OFFSET_MIN_MS);
        assert_eq!(
            offset_from_x(OFFSET_TRACK_X + OFFSET_TRACK_W),
            LYRIC_OFFSET_MAX_MS
        );
        assert_eq!(offset_from_x(OFFSET_TRACK_X + OFFSET_TRACK_W * 0.5), 0);
        assert_eq!(offset_from_x(OFFSET_TRACK_X - 40.0), LYRIC_OFFSET_MIN_MS);
        assert_eq!(
            offset_from_x(OFFSET_TRACK_X + OFFSET_TRACK_W + 40.0),
            LYRIC_OFFSET_MAX_MS
        );
        let sampled = offset_from_x(OFFSET_TRACK_X + OFFSET_TRACK_W * 0.625);
        assert_eq!(sampled % 50, 0);
        assert_eq!(format_offset(150), "+150 ms");
        assert_eq!(format_offset(-150), "-150 ms");
        assert_eq!(format_offset(0), "0 ms");
    }

    #[test]
    fn preview_renders_opaque_panel_and_controls() {
        let path = std::env::temp_dir().join(format!(
            "winx-settings-panel-preview-{}.png",
            std::process::id()
        ));
        render_preview_png(&path, 1.5, false).expect("应能渲染设置面板预览");
        assert!(std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0) > 8_000);
        let _ = std::fs::remove_file(&path);

        let gfx = Gfx::new_layered(CANVAS_W as u32, CANVAS_H as u32, 96.0).unwrap();
        gfx.begin_draw();
        gfx.clear(Color::new(0.0, 0.0, 0.0, 0.0));
        let view = PanelView {
            light: false,
            lyrics: LyricsDisplayMode::Island,
            hide_on_fullscreen: true,
            monitor: MonitorChoice::Cursor,
            lyric_offset_ms: 0,
            quick_douyin: false,
            show_audio_spectrum: true,
            theme_mode: ThemeChoice::System,
            auto_start: false,
            auto_avoid: true,
            avoid_sensitivity: AvoidSensitivity::Standard,
            island_visible: false,
            hover: None,
            pressed: None,
            show_exit: true,
            save_error: None,
            preview_mode: false,
        };
        draw_panel(&gfx, &view);
        gfx.end_draw().unwrap();
        // 画布角落透明，卡片内部不透明。
        assert!(gfx.sample_alpha(0, 0).unwrap() < 4);
        assert!(
            gfx.sample_alpha(CANVAS_W as u32 / 2, CANVAS_H as u32 / 2)
                .unwrap()
                > 200
        );
        assert!(gfx.sample_alpha(30, 30).unwrap() > 200);
    }

    #[test]
    fn shared_offset_clamps_and_saves_settings() {
        let dir = std::env::temp_dir().join(format!(
            "winx-settings-panel-shared-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let shared = PanelShared {
            lyrics_display: Arc::new(AtomicU8::new(LyricsDisplayMode::Island.to_u8())),
            hide_on_fullscreen: Arc::new(AtomicBool::new(true)),
            monitor: Arc::new(AtomicU8::new(MonitorChoice::Cursor.to_u8())),
            lyric_offset_ms: Arc::new(AtomicI32::new(0)),
            quick_douyin: Arc::new(AtomicBool::new(false)),
            show_audio_spectrum: Arc::new(AtomicBool::new(true)),
            theme_mode: Arc::new(AtomicU8::new(ThemeChoice::System.to_u8())),
            auto_start: Arc::new(AtomicBool::new(false)),
            auto_avoid: Arc::new(AtomicBool::new(true)),
            avoid_sensitivity: Arc::new(AtomicU8::new(AvoidSensitivity::Standard.to_u8())),
            island_hwnd: Arc::new(AtomicIsize::new(0)),
            island_visible: Arc::new(AtomicBool::new(true)),
            data_dir: Mutex::new(dir.clone()),
            show_exit: AtomicBool::new(false),
            exit_requested: Arc::new(AtomicBool::new(false)),
        };
        assert!(shared.set_offset(99_999));
        assert_eq!(shared.settings().lyric_offset_ms, LYRIC_OFFSET_MAX_MS);
        shared
            .lyrics_display
            .store(LyricsDisplayMode::Overlay.to_u8(), Ordering::SeqCst);
        shared
            .monitor
            .store(MonitorChoice::Display3.to_u8(), Ordering::SeqCst);
        shared
            .theme_mode
            .store(ThemeChoice::Dark.to_u8(), Ordering::SeqCst);
        shared.auto_start.store(true, Ordering::SeqCst);
        shared.auto_avoid.store(false, Ordering::SeqCst);
        shared
            .avoid_sensitivity
            .store(AvoidSensitivity::Far.to_u8(), Ordering::SeqCst);
        shared.save().expect("应保存设置");
        assert_eq!(
            settings::load(&dir),
            WinxSettings {
                lyrics_display: LyricsDisplayMode::Overlay,
                hide_on_fullscreen: true,
                monitor: MonitorChoice::Display3,
                lyric_offset_ms: LYRIC_OFFSET_MAX_MS,
                quick_douyin: false,
                show_audio_spectrum: true,
                theme_mode: ThemeChoice::Dark,
                auto_start: true,
                auto_avoid: false,
                avoid_sensitivity: AvoidSensitivity::Far,
            }
        );
        assert!(shared.island_visible.load(Ordering::SeqCst));
        shared.toggle_island();
        assert!(!shared.island_visible.load(Ordering::SeqCst));
        shared.toggle_island();
        assert!(shared.island_visible.load(Ordering::SeqCst));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
