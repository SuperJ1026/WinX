//! 顶层独立歌词窗口：始终置顶的半透明分层窗口，位于灵动岛下方并跟随其高度。
//!
//! 这是 `lyricsDisplay = "overlay"` 模式：默认的 `island` 模式由灵动岛窗口内绘制歌词。
//! 独立模式使用单独的原生 Direct2D 分层窗口（不创建 WebView、不占任务栏、不抢焦点、
//! 整窗鼠标穿透：`hit_test` 恒为 false，鼠标事件全部交给下层窗口），并跟随灵动岛所在显示器与高度、
//! 歌词偏移与封面主色。
//! 胶囊默认半透明，光标停在其上时进一步降低不透明度（通过只读轮询光标位置检测 hover，
//! 不捕获鼠标事件）。每句歌词切换时播放「解密」动画：平滑扫描进度 + 逐字符渐变锁定；
//! 动画结束后恢复整行静态绘制，静止时不重绘。

use std::path::Path;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use windows::Win32::Foundation::POINT;
use windows::Win32::UI::WindowsAndMessaging::{GetCursorPos, WM_APP};
use winx_ui::gfx::{Color, Font, Gfx, GlowKind, Rect};
use winx_ui::{render_to_png, LayeredApp, LayeredWindow, WindowEnv, WindowSpec};

use super::super::media::audio::{AudioVisualizer, SPECTRUM_BANDS};
use super::anim::{
    draw_decrypt_glyphs, layout_slots, line_seed, GlyphSlot, KaraokeState, DECRYPT_SECS,
};
use super::{LyricWord, Lyrics};
use crate::native::media::MediaSnapshot;
use crate::native::ui::fit_text_ellipsis;
use crate::theme;

const CLASS_NAME: &str = "WinXLyricsWindow";
const WINDOW_TITLE: &str = "WinX 歌词";
/// 固定歌词画布（DIP）：中间绘制动态宽度的胶囊，四周留投影空间。
pub(crate) const CANVAS_W: f32 = 860.0;
pub(crate) const CANVAS_H: f32 = 68.0;
const PILL_H: f32 = 36.0;
const PILL_Y: f32 = 14.0;
const PILL_RADIUS: f32 = 18.0;
const PILL_PADDING_X: f32 = 26.0;
const MIN_PILL_W: f32 = 160.0;
const MAX_TEXT_W: f32 = 720.0;
/// 独立歌词胶囊右侧紧凑频谱区（与歌词文本并排）。
const OVERLAY_SPECTRUM_W: f32 = 30.0;
const OVERLAY_SPECTRUM_H: f32 = 16.0;
const OVERLAY_SPECTRUM_GAP: f32 = 12.0;
const OVERLAY_SPECTRUM_BARS: usize = 8;
const LYRIC_FONT: Font = Font::TitleLarge;
/// 普通状态歌词胶囊不透明度（表面渐变本身再乘以该值，做到半透明玻璃）。
const PILL_OPACITY: f32 = 0.62;
/// 光标悬停在歌词胶囊上时进一步降低不透明度。
const PILL_HOVER_OPACITY: f32 = 0.05;
/// 悬停透明度过渡的指数平滑速率（越大越快）。
const HOVER_EASE_RATE: f32 = 14.0;

const TIMER_TICK_ID: usize = 20;
/// 33ms：播放中驱动逐字卡拉 OK 扫过与真实频谱刷新（约 30fps）。
const TIMER_TICK_INTERVAL: u32 = 33;
const WM_APP_LYRICS_SYNC: u32 = WM_APP + 12;
const WM_APP_LYRICS_THEME: u32 = WM_APP + 13;
const WM_APP_LYRICS_GEOMETRY: u32 = WM_APP + 14;
const WM_APP_LYRICS_OFFSET: u32 = WM_APP + 15;

#[derive(Clone)]
struct OverlayShared {
    enabled: bool,
    show_audio_spectrum: bool,
    snapshot: MediaSnapshot,
    lyric_offset_ms: i64,
    /// 灵动岛当前显示器中心点（物理像素）；用于把独立歌词窗口对齐到同一块屏幕。
    monitor_point: Option<(i32, i32)>,
}

/// 顶层歌词窗口控制器：跨线程更新媒体快照、开关显示与主题刷新。
pub struct LyricsOverlay {
    shared: Arc<Mutex<OverlayShared>>,
    window: LayeredWindow,
}

impl LyricsOverlay {
    /// 创建隐藏的顶层歌词窗口线程。
    ///
    /// `island_height` 为灵动岛逻辑高度（f32 bits），歌词窗口据此跟随在灵动岛下方移动。
    pub fn start(
        island_height: Arc<AtomicU32>,
        audio: Arc<AudioVisualizer>,
    ) -> Result<Self, String> {
        let shared = Arc::new(Mutex::new(OverlayShared {
            enabled: false,
            show_audio_spectrum: true,
            snapshot: MediaSnapshot::default(),
            lyric_offset_ms: 0,
            monitor_point: None,
        }));
        let thread_shared = Arc::clone(&shared);
        let window = LayeredWindow::spawn("winx-lyrics-ui", lyrics_spec(), move |_init| {
            Ok(LyricsApp::new(thread_shared, island_height, audio))
        })?;
        Ok(Self { shared, window })
    }

    /// 更新媒体快照与启用状态（非阻塞，合并到歌词 UI 线程下一次处理）。
    pub fn update(&self, enabled: bool, snapshot: MediaSnapshot) {
        if let Ok(mut guard) = self.shared.lock() {
            guard.enabled = enabled;
            guard.snapshot = snapshot;
        }
        self.window.post(WM_APP_LYRICS_SYNC, 0, 0);
    }

    /// 只切换启用状态（隐藏灵动岛时同步隐藏歌词层）。
    pub fn set_enabled(&self, enabled: bool) {
        if let Ok(mut guard) = self.shared.lock() {
            guard.enabled = enabled;
        }
        self.window.post(WM_APP_LYRICS_SYNC, 0, 0);
    }

    /// 同步「音频频谱」开关（关闭后歌词胶囊不再显示右侧频谱）。
    pub fn set_show_audio_spectrum(&self, enabled: bool) {
        let changed = if let Ok(mut guard) = self.shared.lock() {
            let changed = guard.show_audio_spectrum != enabled;
            guard.show_audio_spectrum = enabled;
            changed
        } else {
            false
        };
        if changed {
            self.window.post(WM_APP_LYRICS_SYNC, 0, 0);
        }
    }

    /// 主题变化时通知歌词窗口重绘。
    pub fn refresh_theme(&self) {
        self.window.post(WM_APP_LYRICS_THEME, 0, 0);
    }

    /// 灵动岛高度变化（展开/收起弹簧动画）时唤醒歌词窗口重新定位并跟随移动。
    pub fn notify_geometry(&self) {
        self.window.post(WM_APP_LYRICS_GEOMETRY, 0, 0);
    }

    /// 更新歌词偏移（毫秒；正值提前、负值延后），用于独立歌词窗口同步校准。
    pub fn set_lyric_offset_ms(&self, offset_ms: i64) {
        let changed = if let Ok(mut guard) = self.shared.lock() {
            let changed = guard.lyric_offset_ms != offset_ms;
            guard.lyric_offset_ms = offset_ms;
            changed
        } else {
            false
        };
        if changed {
            self.window.post(WM_APP_LYRICS_OFFSET, 0, 0);
        }
    }

    /// 同步灵动岛所在显示器的中心点，让独立歌词窗口跟随到同一块屏幕。
    pub fn set_monitor_point(&self, point: Option<(i32, i32)>) {
        let changed = if let Ok(mut guard) = self.shared.lock() {
            let changed = guard.monitor_point != point;
            guard.monitor_point = point;
            changed
        } else {
            false
        };
        if changed {
            self.window.post(WM_APP_LYRICS_GEOMETRY, 0, 0);
        }
    }
}

fn lyrics_spec() -> WindowSpec {
    WindowSpec {
        class_name: CLASS_NAME,
        title: WINDOW_TITLE,
        initial_canvas: (CANVAS_W, CANVAS_H),
        click_through: true,
    }
}

fn overlay_spectrum_reserve(show_spectrum: bool) -> f32 {
    if show_spectrum {
        OVERLAY_SPECTRUM_GAP + OVERLAY_SPECTRUM_W
    } else {
        0.0
    }
}

fn overlay_pill_width(total_width: f32, reserve: f32) -> f32 {
    let max_pill_w = MAX_TEXT_W + PILL_PADDING_X * 2.0 + reserve;
    (total_width + PILL_PADDING_X * 2.0 + reserve).clamp(MIN_PILL_W, max_pill_w.max(MIN_PILL_W))
}

struct LyricsApp {
    shared: Arc<Mutex<OverlayShared>>,
    island_height: Arc<AtomicU32>,
    audio: Arc<AudioVisualizer>,
    theme_version: u64,
    enabled: bool,
    show_spectrum: bool,
    active: bool,
    base_position_ms: u64,
    base_instant: Instant,
    playing: bool,
    duration_ms: u64,
    lyrics: Option<Arc<Lyrics>>,
    current_line: String,
    current_line_start: u64,
    current_line_end_ms: u64,
    current_line_words: Vec<LyricWord>,
    line_text: String,
    line_seed: u64,
    slots: Vec<GlyphSlot>,
    line_total_width: f32,
    anim_elapsed: f64,
    last_island_height: f32,
    lyric_offset_ms: i64,
    lyric_position_offset_ms: u64,
    accent: Option<[u8; 3]>,
    last_monitor_point: Option<(i32, i32)>,
    spectrum_display: [f32; OVERLAY_SPECTRUM_BARS],
    /// 悬停目标（0.0 普通 / 1.0 光标位于歌词胶囊上）。
    hover_target: f32,
    /// 平滑过渡后的悬停程度。
    hover_value: f32,
}

impl LyricsApp {
    fn new(
        shared: Arc<Mutex<OverlayShared>>,
        island_height: Arc<AtomicU32>,
        audio: Arc<AudioVisualizer>,
    ) -> Self {
        let (snapshot, lyric_offset_ms, show_spectrum) = shared
            .lock()
            .map(|guard| {
                (
                    guard.snapshot.clone(),
                    guard.lyric_offset_ms,
                    guard.show_audio_spectrum,
                )
            })
            .unwrap_or_default();
        let last_island_height = f32::from_bits(island_height.load(Ordering::Relaxed));
        Self {
            shared,
            island_height,
            audio,
            theme_version: theme::theme_version(),
            enabled: false,
            show_spectrum,
            active: snapshot.active,
            base_position_ms: snapshot.position_ms,
            base_instant: Instant::now(),
            playing: snapshot.playing,
            duration_ms: snapshot.duration_ms,
            lyrics: snapshot.lyrics.clone(),
            accent: snapshot.accent.map(|accent| accent.primary),
            current_line: String::new(),
            current_line_start: 0,
            current_line_end_ms: 0,
            current_line_words: Vec::new(),
            line_text: String::new(),
            line_seed: 0,
            slots: Vec::new(),
            line_total_width: 0.0,
            anim_elapsed: DECRYPT_SECS,
            last_island_height,
            lyric_offset_ms,
            lyric_position_offset_ms: snapshot.lyric_position_offset_ms,
            last_monitor_point: None,
            spectrum_display: [0.0; OVERLAY_SPECTRUM_BARS],
            hover_target: 0.0,
            hover_value: 0.0,
        }
    }

    fn sync_theme(&mut self) -> bool {
        let version = theme::theme_version();
        if version == self.theme_version {
            return false;
        }
        self.theme_version = version;
        true
    }

    fn current_position_ms(&self) -> u64 {
        let elapsed = if self.playing {
            self.base_instant.elapsed().as_millis() as u64
        } else {
            0
        };
        let position = self.base_position_ms.saturating_add(elapsed);
        if self.duration_ms > 0 {
            position.min(self.duration_ms)
        } else {
            position
        }
    }

    fn clear_line(&mut self) {
        self.current_line.clear();
        self.current_line_start = 0;
        self.current_line_end_ms = 0;
        self.current_line_words.clear();
        self.line_text.clear();
        self.line_seed = 0;
        self.slots.clear();
        self.line_total_width = 0.0;
        self.anim_elapsed = DECRYPT_SECS;
    }

    fn rebuild_layout(&mut self, env: &WindowEnv) {
        let Some(gfx) = env.gfx() else {
            self.line_text.clear();
            self.slots.clear();
            self.line_total_width = 0.0;
            return;
        };
        let fitted = fit_text_ellipsis(gfx, &self.current_line, LYRIC_FONT, MAX_TEXT_W);
        let (slots, total_width) = layout_slots(gfx, &fitted, LYRIC_FONT);
        self.line_text = fitted;
        self.slots = slots;
        self.line_total_width = total_width;
    }

    fn lookup_position_ms(&self) -> u64 {
        (self.current_position_ms() as i64
            + self.lyric_offset_ms
            + self.lyric_position_offset_ms as i64)
            .max(0) as u64
    }

    /// 根据当前播放位置检查歌词行；行变化时重建布局并从头播放解密动画。
    fn sync_line(&mut self, env: &mut WindowEnv) -> bool {
        let position = self.lookup_position_ms();
        let next = self
            .lyrics
            .as_ref()
            .and_then(|lyrics| lyrics.line_at(position))
            .filter(|line| !line.text.trim().is_empty())
            .map(|line| {
                (
                    line.start_ms,
                    line.end_ms,
                    line.text.clone(),
                    line.words.clone(),
                )
            });
        let Some((start_ms, end_ms, text, words)) = next else {
            let had_line = !self.current_line.is_empty();
            if had_line {
                self.clear_line();
            }
            return had_line;
        };
        if self.current_line != text || self.current_line_start != start_ms {
            self.current_line = text.clone();
            self.current_line_start = start_ms;
            self.current_line_end_ms = end_ms;
            self.current_line_words = words;
            self.line_seed = line_seed(start_ms, &text);
            self.rebuild_layout(env);
            self.anim_elapsed = 0.0;
            return true;
        }
        false
    }

    /// 刷新右侧真实频谱：从共享 WASAPI 回环分析器读取 16 段并合并为 8 根紧凑柱。
    /// 返回是否有可见变化。
    fn advance_spectrum(&mut self, dt: f32) -> bool {
        let mut target = [0.0f32; OVERLAY_SPECTRUM_BARS];
        if self.show_spectrum && self.enabled && self.active && self.playing {
            let bands = self.audio.snapshot();
            let group = (SPECTRUM_BANDS / OVERLAY_SPECTRUM_BARS).max(1);
            for (index, target_slot) in target.iter_mut().enumerate() {
                let start = index * group;
                let end = if index + 1 == OVERLAY_SPECTRUM_BARS {
                    SPECTRUM_BANDS
                } else {
                    ((index + 1) * group).min(SPECTRUM_BANDS)
                };
                *target_slot = bands[start.min(SPECTRUM_BANDS - 1)..end.max(start + 1)]
                    .iter()
                    .cloned()
                    .fold(0.0f32, f32::max);
            }
        }
        let dt = dt.clamp(0.0, 0.25);
        let mut changed = false;
        for index in 0..OVERLAY_SPECTRUM_BARS {
            let current = self.spectrum_display[index];
            let target = target[index].clamp(0.0, 1.0);
            let rate = if target > current { 38.0 } else { 9.0 };
            let factor = 1.0 - (-dt * rate).exp();
            let mut next = (current + (target - current) * factor).clamp(0.0, 1.0);
            if next < 0.006 {
                next = 0.0;
            }
            if (next - current).abs() > 0.0005 {
                changed = true;
            }
            self.spectrum_display[index] = next;
        }
        changed
    }

    fn update_timer(&mut self, env: &mut WindowEnv) {
        // 注意：request_show 只在消息处理末尾才真正置 visible；这里不能要求 env.is_visible()，
        // 否则首次显示时定时器会被错误注销，导致歌词行不再跟随播放推进。
        // 暂停时仍保留 80ms 轻量轮询，用于检测鼠标悬停并调整半透明程度。
        if self.enabled && self.active && self.lyrics.is_some() {
            env.ensure_timer(TIMER_TICK_ID, TIMER_TICK_INTERVAL);
        } else {
            env.kill_timer(TIMER_TICK_ID);
        }
    }

    fn update_hover(&mut self, env: &WindowEnv) -> bool {
        let hovered = if self.line_total_width > 0.0 {
            let mut point = POINT::default();
            if unsafe { GetCursorPos(&mut point) }.is_ok() {
                let (window_x, window_y) = self.window_origin(env, env.pixel_size());
                let scale = env.scale().max(0.25);
                let local_x = (point.x - window_x) as f32 / scale;
                let local_y = (point.y - window_y) as f32 / scale;
                let reserve = overlay_spectrum_reserve(self.show_spectrum);
                let pill_w = overlay_pill_width(self.line_total_width, reserve);
                let pill_x = (CANVAS_W - pill_w) * 0.5;
                Rect::new(pill_x, PILL_Y, pill_w, PILL_H).contains(local_x, local_y)
            } else {
                false
            }
        } else {
            false
        };
        let target = if hovered { 1.0 } else { 0.0 };
        if (target - self.hover_target).abs() > 0.001 {
            self.hover_target = target;
            true
        } else {
            false
        }
    }

    fn apply_monitor_point(&mut self, env: &mut WindowEnv, point: Option<(i32, i32)>) {
        if self.last_monitor_point == point {
            return;
        }
        self.last_monitor_point = point;
        match point {
            Some((x, y)) => env.refresh_monitor_at((x, y)),
            None => env.refresh_monitor(),
        }
    }

    fn apply_model(&mut self, env: &mut WindowEnv, enabled: bool, snapshot: MediaSnapshot) {
        let (lyric_offset_ms, monitor_point, show_spectrum) = self
            .shared
            .lock()
            .map(|guard| {
                (
                    guard.lyric_offset_ms,
                    guard.monitor_point,
                    guard.show_audio_spectrum,
                )
            })
            .unwrap_or((0, None, true));
        self.enabled = enabled;
        self.show_spectrum = show_spectrum;
        if !show_spectrum {
            self.spectrum_display = [0.0; OVERLAY_SPECTRUM_BARS];
        }
        self.theme_version = theme::theme_version();
        self.base_position_ms = snapshot.position_ms;
        self.base_instant = Instant::now();
        self.playing = snapshot.playing;
        self.duration_ms = snapshot.duration_ms;
        self.active = snapshot.active;
        self.lyrics = snapshot.lyrics.clone();
        self.lyric_offset_ms = lyric_offset_ms;
        self.lyric_position_offset_ms = snapshot.lyric_position_offset_ms;
        self.accent = snapshot.accent.map(|accent| accent.primary);
        let has_lyrics = snapshot.active
            && snapshot
                .lyrics
                .as_ref()
                .is_some_and(|lyrics| !lyrics.lines.is_empty());
        if !(enabled && has_lyrics) {
            self.clear_line();
            if env.is_visible() {
                env.hide_window();
            } else {
                env.kill_timer(TIMER_TICK_ID);
            }
            return;
        }
        if !env.is_visible() {
            self.apply_monitor_point(env, monitor_point);
            env.request_show();
        }
        let line_changed = self.sync_line(env);
        self.update_timer(env);
        if line_changed {
            env.request_animation();
        } else {
            // 同一行收到快照/主题/暂停变化：单帧重绘即可（解码动画仍在进行时也会保持循环）。
            env.request_animation();
        }
    }
}

impl LayeredApp for LyricsApp {
    fn canvas_size(&self, _env: &WindowEnv) -> (f32, f32) {
        (CANVAS_W, CANVAS_H)
    }

    fn window_origin(&self, env: &WindowEnv, pixel_size: (i32, i32)) -> (i32, i32) {
        let work = env.work();
        let work_w = (work.right - work.left).max(1);
        let center_x = work.left + work_w / 2;
        let (width, height) = pixel_size;
        let x = (center_x - width / 2).clamp(work.left, (work.right - width).max(work.left));
        let island_h =
            f32::from_bits(self.island_height.load(Ordering::Relaxed)).clamp(20.0, 240.0);
        let offset = ((island_h + 2.0) * env.scale()).round() as i32;
        let max_y = (work.bottom - height).max(work.top);
        let y = (work.top + offset).clamp(work.top, max_y);
        (x, y)
    }

    fn draw(&self, gfx: &Gfx) {
        if self.line_text.is_empty() || self.line_total_width <= 0.0 {
            return;
        }
        let progress = (self.anim_elapsed / DECRYPT_SECS).clamp(0.0, 1.0) as f32;
        let karaoke = KaraokeState {
            position_ms: self.lookup_position_ms(),
            line_start_ms: self.current_line_start,
            line_end_ms: self.current_line_end_ms,
            words: &self.current_line_words,
        };
        let spectrum = self.show_spectrum.then_some(&self.spectrum_display);
        draw_overlay(
            gfx,
            theme::is_light(),
            &self.line_text,
            &self.slots,
            self.line_total_width,
            progress,
            self.line_seed,
            self.hover_value,
            self.accent,
            Some(karaoke),
            spectrum,
            self.playing,
        );
    }

    fn frame(&mut self, _env: &mut WindowEnv, elapsed_ms: f64) -> bool {
        let _ = self.sync_theme();
        let dt_secs = (elapsed_ms / 1000.0).clamp(0.0, 0.1);
        let dt = dt_secs as f32;
        let current_height = f32::from_bits(self.island_height.load(Ordering::Relaxed));
        let geometry_changing = (current_height - self.last_island_height).abs() > 0.01;
        self.last_island_height = current_height;
        if (self.hover_target - self.hover_value).abs() > 0.001 {
            let factor = 1.0 - (-dt * HOVER_EASE_RATE).exp();
            self.hover_value += (self.hover_target - self.hover_value) * factor;
            if (self.hover_target - self.hover_value).abs() < 0.002 {
                self.hover_value = self.hover_target;
            }
        }
        let hover_changing = (self.hover_target - self.hover_value).abs() > 0.001;
        if self.anim_elapsed < DECRYPT_SECS {
            self.anim_elapsed = (self.anim_elapsed + dt_secs).min(DECRYPT_SECS);
        }
        self.anim_elapsed < DECRYPT_SECS || hover_changing || geometry_changing
    }

    fn hit_test(&self, _point: (f32, f32)) -> bool {
        // 歌词层完全鼠标穿透，不阻挡下层窗口操作（WM_NCHITTEST 返回 HTTRANSPARENT）。
        false
    }

    fn on_timer(&mut self, env: &mut WindowEnv, id: usize, _elapsed_ms: f64) {
        if id != TIMER_TICK_ID {
            return;
        }
        let theme_changed = self.sync_theme();
        let line_changed = self.sync_line(env);
        let hover_changed = self.update_hover(env);
        let spectrum_changed = self.advance_spectrum(TIMER_TICK_INTERVAL as f32 / 1000.0);
        // 显示配置变化后重新对齐固定显示器（内部只在 work/dpi 真变化时标记重建）。
        if let Some((x, y)) = self
            .shared
            .lock()
            .ok()
            .and_then(|guard| guard.monitor_point)
        {
            let before_work = env.work();
            let before_dpi = env.dpi();
            env.refresh_monitor_at((x, y));
            if env.work() != before_work || (env.dpi() - before_dpi).abs() > 0.5 {
                env.request_animation();
            }
        }
        let playing_now = self.enabled && self.active && self.playing && !self.line_text.is_empty();
        if theme_changed || line_changed || hover_changed || spectrum_changed || playing_now {
            env.request_animation();
        }
    }

    fn on_surface_changed(&mut self, env: &mut WindowEnv) {
        if !self.current_line.is_empty() {
            self.rebuild_layout(env);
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
            WM_APP_LYRICS_SYNC => {
                let model = self
                    .shared
                    .lock()
                    .map(|guard| (guard.enabled, guard.snapshot.clone()))
                    .unwrap_or((false, MediaSnapshot::default()));
                self.apply_model(env, model.0, model.1);
                Some(0)
            }
            WM_APP_LYRICS_THEME => {
                if self.sync_theme() {
                    env.request_animation();
                }
                Some(0)
            }
            WM_APP_LYRICS_GEOMETRY => {
                let point = self
                    .shared
                    .lock()
                    .ok()
                    .and_then(|guard| guard.monitor_point);
                self.apply_monitor_point(env, point);
                env.request_animation();
                Some(0)
            }
            WM_APP_LYRICS_OFFSET => {
                let offset = self
                    .shared
                    .lock()
                    .map(|guard| guard.lyric_offset_ms)
                    .unwrap_or(self.lyric_offset_ms);
                if offset != self.lyric_offset_ms {
                    self.lyric_offset_ms = offset;
                    if self.enabled && env.gfx().is_some() {
                        let _ = self.sync_line(env);
                        env.request_animation();
                    }
                }
                Some(0)
            }
            _ => None,
        }
    }

    fn on_close(&mut self, env: &mut WindowEnv) {
        env.hide_window();
    }

    fn on_destroy(&mut self, _env: &mut WindowEnv) {
        if let Ok(mut guard) = self.shared.lock() {
            guard.enabled = false;
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_overlay(
    gfx: &Gfx,
    light: bool,
    line_text: &str,
    slots: &[GlyphSlot],
    total_width: f32,
    progress: f32,
    seed: u64,
    hover: f32,
    accent: Option<[u8; 3]>,
    karaoke: Option<KaraokeState<'_>>,
    spectrum: Option<&[f32; OVERLAY_SPECTRUM_BARS]>,
    playing: bool,
) {
    if line_text.is_empty() || total_width <= 0.0 || slots.is_empty() {
        return;
    }
    let p = theme::palette(light);
    let hover = hover.clamp(0.0, 1.0);
    let accent_color = accent
        .map(|[r, g, b]| Color::new(r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0, 1.0));
    let highlight_color = match accent_color {
        Some(color) if light => color.mix(Color::rgb(0x000000), 0.28),
        Some(color) => color.mix(Color::rgb(0xFFFFFF), 0.42),
        None => p.lyric,
    };
    let reserve = overlay_spectrum_reserve(spectrum.is_some());
    let pill_w = overlay_pill_width(total_width, reserve);
    let pill = Rect::new((CANVAS_W - pill_w) * 0.5, PILL_Y, pill_w, PILL_H);
    let pill_opacity = PILL_OPACITY + (PILL_HOVER_OPACITY - PILL_OPACITY) * hover;
    let text_alpha = 1.0 - 0.14 * hover;
    gfx.draw_soft_shadow(
        pill,
        PILL_RADIUS,
        20.0,
        4.0,
        (0.26 * (1.0 - 0.35 * hover)) * p.shadow_scale,
    );
    gfx.fill_surface_round_rect_tone(pill, PILL_RADIUS, pill_opacity, p.surface());
    gfx.stroke_round_rect(
        pill.inset(0.5, 0.5),
        PILL_RADIUS - 0.5,
        p.overlay(0.16 - 0.06 * hover),
        1.0,
    );
    gfx.stroke_round_rect(
        pill.inset(1.4, 1.4),
        PILL_RADIUS - 1.4,
        p.overlay(0.05 * (1.0 - hover)),
        1.0,
    );

    // 歌词文本在左侧文本区居中；开启频谱时右侧预留紧凑频谱区。
    let text_area_w = pill_w - PILL_PADDING_X * 2.0 - reserve;
    let text_x = pill.x + PILL_PADDING_X + ((text_area_w - total_width) * 0.5).max(0.0);
    let text_y = PILL_Y + (PILL_H - 24.0) * 0.5;
    let progress = progress.clamp(0.0, 1.0);

    if let Some(levels) = spectrum {
        let spectrum_rect = Rect::new(
            pill.right() - PILL_PADDING_X - OVERLAY_SPECTRUM_W,
            PILL_Y + (PILL_H - OVERLAY_SPECTRUM_H) * 0.5,
            OVERLAY_SPECTRUM_W,
            OVERLAY_SPECTRUM_H,
        );
        draw_overlay_spectrum(
            gfx,
            spectrum_rect,
            levels,
            playing,
            highlight_color,
            text_alpha,
        );
    }

    if progress < 1.0 {
        // 扫描前端柔光（仅动画中可见，作为解密进度的高光提示）。
        let eased = progress * progress * (3.0 - 2.0 * progress);
        let len = slots.len().max(1) as f32;
        let fade_chars = 2.6f32;
        let front = eased * (len + fade_chars);
        let glow_factor = (progress * (1.0 - progress) * 4.0).clamp(0.0, 1.0);
        if glow_factor > 0.01 {
            let front_index = ((front - fade_chars * 0.5).clamp(0.0, len - 0.001)) as usize;
            let slot = &slots[front_index.min(slots.len() - 1)];
            let glow_x = (text_x + slot.x + slot.width * 0.5).clamp(
                pill.x + 24.0,
                (pill.right() - reserve - 24.0).max(pill.x + 24.0),
            );
            let glow_opacity = 0.16 * p.glow_scale * glow_factor * (1.0 - 0.3 * hover);
            if let Some(color) = accent_color {
                gfx.glow_tinted(
                    glow_x,
                    pill.y + PILL_H * 0.5,
                    28.0,
                    13.0,
                    color,
                    glow_opacity * 1.25,
                );
            } else {
                gfx.glow(
                    glow_x,
                    pill.y + PILL_H * 0.5,
                    28.0,
                    13.0,
                    GlowKind::Warm,
                    glow_opacity,
                );
            }
        }
    }

    draw_decrypt_glyphs(
        gfx,
        line_text,
        slots,
        LYRIC_FONT,
        text_x,
        text_y,
        24.0,
        p.text_primary,
        highlight_color,
        text_alpha,
        progress,
        seed,
        karaoke,
    );
}

fn draw_overlay_spectrum(
    gfx: &Gfx,
    rect: Rect,
    levels: &[f32; OVERLAY_SPECTRUM_BARS],
    playing: bool,
    color: Color,
    alpha: f32,
) {
    let bars = OVERLAY_SPECTRUM_BARS;
    let gap = 1.6f32;
    let bar_w = ((rect.w - gap * (bars.saturating_sub(1)) as f32) / bars as f32).max(1.0);
    for (index, level) in levels.iter().take(bars).enumerate() {
        let level = level.clamp(0.0, 1.0);
        let height = (bar_w + (rect.h - bar_w) * level).clamp(bar_w, rect.h);
        let x = rect.x + index as f32 * (bar_w + gap);
        let y = rect.bottom() - height;
        let bar_alpha = (0.42 + 0.58 * level) * if playing { 1.0 } else { 0.68 } * alpha;
        gfx.fill_round_rect(
            Rect::new(x, y, bar_w, height),
            bar_w * 0.5,
            color.with_alpha(bar_alpha),
        );
    }
}

/// 离屏渲染歌词顶层胶囊预览（`lyrics` / `lyrics-light` / `lyrics-decrypt` / `lyrics-hover`）。
pub(crate) fn render_preview_png(path: &Path, scale: f32, mode: &str) -> Result<(), String> {
    let light = mode.contains("light");
    let decrypt = mode.contains("decrypt");
    let hover = if mode.contains("hover") { 1.0 } else { 0.0 };
    let scale = scale.clamp(0.75, 3.0);
    let pixel_width = (CANVAS_W * scale).round().max(1.0) as u32;
    let pixel_height = (CANVAS_H * scale).round().max(1.0) as u32;
    render_to_png(path, pixel_width, pixel_height, 96.0 * scale, |gfx| {
        gfx.clear(if light {
            Color::rgb(0xEDE6DB)
        } else {
            Color::rgb(0x1D1813)
        });
        let sample = "耳机里的节拍 跟着心跳摇摆";
        let fitted = fit_text_ellipsis(gfx, sample, LYRIC_FONT, MAX_TEXT_W);
        let (slots, total_width) = layout_slots(gfx, &fitted, LYRIC_FONT);
        let seed = line_seed(72_000, &fitted);
        let karaoke = KaraokeState {
            position_ms: 76_500,
            line_start_ms: 72_000,
            line_end_ms: 84_000,
            words: &[],
        };
        let preview_levels: [f32; OVERLAY_SPECTRUM_BARS] =
            [0.60, 0.88, 0.72, 0.52, 0.80, 0.64, 0.46, 0.32];
        draw_overlay(
            gfx,
            light,
            &fitted,
            &slots,
            total_width,
            if decrypt { 0.42 } else { 1.0 },
            seed,
            hover,
            None,
            Some(karaoke),
            Some(&preview_levels),
            true,
        );
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn controller_starts_hidden_and_shuts_down() {
        let height = Arc::new(AtomicU32::new(34.0f32.to_bits()));
        let overlay =
            LyricsOverlay::start(height, AudioVisualizer::start()).expect("歌词顶层窗口应能启动");
        overlay.set_enabled(false);
        overlay.refresh_theme();
        overlay.notify_geometry();
        overlay.update(false, MediaSnapshot::default());
        overlay.set_lyric_offset_ms(120);
        overlay.set_monitor_point(Some((320, 180)));
        drop(overlay);
    }
}
