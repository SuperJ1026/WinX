//! WinX 灵动岛界面：贴顶黑色胶囊 + 点击横向展开的宽胶囊。
//!
//! 灵动岛形态与手感：
//! - 紧贴屏幕工作区顶部（上半圆角被画布上沿裁掉，只露出贴顶的胶囊形），
//!   不像悬浮卡片窗口；纯近黑玻璃底，无标题栏/关闭按钮/页脚；
//! - 收起态是紧凑小胶囊（默认实时 `HH:mm`；系统媒体播放时切换为迷你专辑块 + 曲名）；
//!   开启「灵动岛内歌词」且当前有歌词行时，胶囊会根据歌词长度平滑加宽（上限同展开态 384），
//!   封面右侧以逐字解密动画显示当前歌词；
//! - 展开态是宽而矮的横向胶囊：默认显示大号时间/日期，有媒体会话时变成
//!   专辑块 + 均衡器、曲名/当前歌词行（灵动岛内歌词模式替代歌手行）、进度条与上一首/播放暂停/下一首；
//! - 按下时整体压扁（squish），松开以欠阻尼弹簧弹性回弹；悬停轻微横向膨胀；
//! - 展开时宽度先拉开、高度稍后跟随（双弹簧错频），内容缩放+淡入变形；
//! - 再次点击岛、点击外部或按 Esc 收起；点击媒体控制按钮只发送媒体命令。
//!
//! 高性能要点：
//! - 固定透明画布（456×120），窗口尺寸/位置/区域在动画期间完全不变；
//! - 布局常量固定，绘制热路径无文字测量、无 D2D 资源重建与布局分配；
//! - 弹簧动画由运行时按显示器 vsync（DwmFlush）驱动，静止时完全停止；
//!   均衡器动画只在「可见 + 正在播放」时由 80ms 轻量定时器逐帧触发。

use std::sync::Arc;

use windows::Win32::Foundation::SYSTEMTIME;
use windows::Win32::System::SystemInformation::GetLocalTime;

use super::audio::SPECTRUM_BANDS;
use super::icons::{draw_icon, Icon};
use super::lyric_anim::{
    draw_decrypt_glyphs, layout_slots, line_seed, GlyphSlot, KaraokeState, DECRYPT_SECS,
};
use super::lyrics::LyricWord;
use super::media::{MediaCommand, MediaSnapshot};
use crate::settings::LyricsDisplayMode;
use crate::theme::Palette;
use winx_ui::gfx::{Color, Font, Gfx, GlowKind, ImageData, Rect, TextAlign, VAlign};

/// 收起态逻辑尺寸（贴顶紧凑胶囊）。
pub const COLLAPSED_W: f32 = 144.0;
pub const COLLAPSED_H: f32 = 34.0;
/// 鼠标靠近自动向上避让后保留的极小贴顶边界高度（DIP）。
pub const AVOID_SLIVER_H: f32 = 6.2;
/// 避让态顶部高亮短条宽度（DIP），提示极小边界的位置。
const AVOID_HANDLE_W: f32 = 36.0;
/// 展开态逻辑尺寸（宽而矮的横向胶囊）。
pub const EXPANDED_W: f32 = 384.0;
/// 展开媒体态逻辑宽度：比时钟态加宽，在右侧容纳真实音频频谱。
pub const MEDIA_EXPANDED_W: f32 = 480.0;
pub const EXPANDED_H: f32 = 94.0;
pub const EXPANDED_RADIUS: f32 = 36.0;
/// 固定透明画布：左右给悬停膨胀/投影留白，底部给投影留白，顶部贴屏。
pub const CANVAS_W: f32 = MEDIA_EXPANDED_W + 72.0;
pub const CANVAS_H: f32 = EXPANDED_H + 26.0;

/// 展开媒体态右侧频谱区几何（相对展开内容左上角，DIP）。
const SPECTRUM_DIVIDER_X: f32 = 383.0;
const SPECTRUM_X: f32 = 392.0;
const SPECTRUM_Y: f32 = 22.0;
const SPECTRUM_W: f32 = 72.0;
const SPECTRUM_H: f32 = 50.0;
const SPECTRUM_BAR_GAP: f32 = 2.0;
/// 频谱峰值点停留时长（秒）与回落速度（满幅/秒）。
const SPECTRUM_PEAK_HOLD_SECS: f32 = 0.10;
const SPECTRUM_PEAK_FALL_SPEED: f32 = 1.15;

/// 展开态标题可用宽度（与布局矩形一致，DIP）。
const TITLE_VIEW_WIDTH: f32 = 160.0;
/// 长标题滚动到末尾时额外留出的右间距（DIP），让末尾字符完整露出。
const TITLE_END_GAP: f32 = 14.0;
/// 长标题滚动平均速度（DIP/秒）。
const TITLE_MARQUEE_SPEED: f32 = 24.0;
/// 长标题在两端各停留的时间（秒）。
const TITLE_MARQUEE_PAUSE: f32 = 1.2;
/// 灵动岛内歌词收起态布局：左右内边距各 15、封面 20、封面与文字间距 10。
const LYRIC_SIDE_PADDING: f32 = 15.0;
const LYRIC_TILE_SIZE: f32 = 20.0;
const LYRIC_TILE_GAP: f32 = 10.0;
/// 收起态歌词胶囊右侧紧凑频谱区（与歌词文本并排）。
const LYRIC_SPECTRUM_W: f32 = 30.0;
const LYRIC_SPECTRUM_H: f32 = 16.0;
const LYRIC_SPECTRUM_GAP: f32 = 9.0;
const LYRIC_SPECTRUM_BARS: usize = 8;
/// 收起态歌词可视文本宽度：胶囊最大宽度不超过展开态 384，超出在视口内跑马灯滚动。
const ISLAND_LYRIC_MAX_TEXT_W: f32 =
    EXPANDED_W - (LYRIC_SIDE_PADDING * 2.0 + LYRIC_TILE_SIZE + LYRIC_TILE_GAP);
const ISLAND_LYRIC_FONT: Font = Font::TitleLarge;
const COLLAPSED_LYRIC_LINE_H: f32 = 24.0;
/// 展开态第二行歌词（替代歌手行）的字体、行高与可视宽度。
const EXPANDED_LYRIC_FONT: Font = Font::BodyCompact;
const EXPANDED_LYRIC_LINE_H: f32 = 17.0;
const EXPANDED_LYRIC_MAX_TEXT_W: f32 = TITLE_VIEW_WIDTH;
/// 歌词滚动到末尾时额外留出的右间距（DIP），让末尾字符完整露出。
const LYRIC_MARQUEE_END_GAP: f32 = 10.0;
/// 歌词滚动平均速度（DIP/秒）。
const LYRIC_MARQUEE_SPEED: f32 = 26.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hit {
    Island,
    MediaPrev,
    MediaPlayPause,
    MediaNext,
    MediaProgress,
}

#[derive(Clone, Copy, Debug, Default)]
struct Spring {
    value: f32,
    velocity: f32,
    target: f32,
}

impl Spring {
    fn new(value: f32) -> Self {
        Self {
            value,
            velocity: 0.0,
            target: value,
        }
    }

    fn snap(&mut self, value: f32) {
        self.value = value;
        self.target = value;
        self.velocity = 0.0;
    }

    /// 半隐式欧拉弹簧，按 8ms 分步保证高刚度下稳定。
    fn step(&mut self, dt: f32, stiffness: f32, damping: f32) -> bool {
        let delta = self.target - self.value;
        if delta.abs() < 0.0006 && self.velocity.abs() < 0.003 {
            self.value = self.target;
            self.velocity = 0.0;
            return false;
        }
        let dt = dt.clamp(0.0001, 0.05);
        let steps = ((dt / 0.008).ceil() as usize).max(1);
        let h = dt / steps as f32;
        for _ in 0..steps {
            let acceleration = delta * stiffness - self.velocity * damping;
            self.velocity += acceleration * h;
            self.value += self.velocity * h;
        }
        if (self.target - self.value).abs() < 0.0006 && self.velocity.abs() < 0.003 {
            self.value = self.target;
            self.velocity = 0.0;
            false
        } else {
            true
        }
    }

    fn step_toward(&mut self, target: f32, dt: f32, stiffness: f32, damping: f32) -> bool {
        self.target = target;
        self.step(dt, stiffness, damping)
    }
}

#[derive(Clone, Debug)]
struct Clock {
    time: String,
    date: String,
    weekday: String,
}

impl Clock {
    fn now() -> Self {
        let st: SYSTEMTIME = unsafe { GetLocalTime() };
        let weekday = match st.wDayOfWeek {
            0 => "周日",
            1 => "周一",
            2 => "周二",
            3 => "周三",
            4 => "周四",
            5 => "周五",
            _ => "周六",
        };
        Self {
            time: format!("{:02}:{:02}", st.wHour, st.wMinute),
            date: format!("{}月{}日", st.wMonth, st.wDay),
            weekday: weekday.to_string(),
        }
    }
}

pub struct UiState {
    light: bool,
    expanded: bool,
    hover: Option<Hit>,
    pressed: Option<Hit>,
    expand_w: Spring,
    expand_h: Spring,
    appear: Spring,
    /// 鼠标自动避让进度（0 = 正常贴顶胶囊，1 = 向上收缩只保留极小边界）。
    avoid: Spring,
    hover_spring: Spring,
    press_spring: Spring,
    clock: Clock,
    media: MediaSnapshot,
    media_title_compact: String,
    media_title_full: String,
    /// 完整标题用 [`Font::TitleLarge`] 测量出的真实宽度（DIP）。
    title_width: f32,
    /// 已测量过宽度的标题文本，避免每次快照刷新都重复测量。
    title_measured: String,
    /// 长标题滚动周期内的相位（秒）。
    title_scroll_phase: f32,
    /// 当前标题向左滚动的偏移量（DIP）。
    title_scroll_offset: f32,
    media_artist_full: String,
    media_presence: Spring,
    /// 本地时钟平滑外推的播放位置（毫秒），每 33ms 随媒体定时器推进，快照到达时校准。
    media_position_ms: f32,
    /// 真实音频频谱目标（来自 WASAPI 回环 + FFT，由媒体定时器刷新）。
    spectrum_target: [f32; SPECTRUM_BANDS],
    /// 界面平滑后的频谱柱高度（快起慢落）。
    spectrum_display: [f32; SPECTRUM_BANDS],
    /// 峰值点高度与停顿倒计时。
    spectrum_peaks: [f32; SPECTRUM_BANDS],
    spectrum_hold: [f32; SPECTRUM_BANDS],
    hover_prev: Spring,
    press_prev: Spring,
    hover_play: Spring,
    press_play: Spring,
    hover_next: Spring,
    press_next: Spring,
    hover_progress: Spring,
    dragging_progress: bool,
    drag_ratio: f32,
    drag_position_ms: f32,
    drag_time_label: String,
    /// 是否在灵动岛窗口内显示歌词（false 时由独立顶层歌词胶囊显示）。
    island_lyrics: bool,
    /// 是否显示真实音频频谱（默认开启；可在设置面板关闭）。
    show_audio_spectrum: bool,
    /// 当前歌词行原文与开始时间（用于检测换行和生成真随机种子）。
    lyric_line: String,
    lyric_line_start: u64,
    /// 当前歌词行结束时间与逐字/逐词时间片段（用于卡拉 OK 高亮）。
    lyric_line_end_ms: u64,
    lyric_line_words: Vec<LyricWord>,
    lyric_seed: u64,
    /// 收起态（胶囊内）完整歌词文本/字形槽位/总宽度（超宽时在视口内滚动）。
    lyric_collapsed_text: String,
    lyric_collapsed_slots: Vec<GlyphSlot>,
    lyric_collapsed_width: f32,
    /// 展开态第二行（歌手行位置）完整歌词文本/字形槽位/总宽度。
    lyric_expanded_text: String,
    lyric_expanded_slots: Vec<GlyphSlot>,
    lyric_expanded_width: f32,
    /// 歌词行变化后等待下一次 Gfx 测量排版。
    lyric_layout_pending: bool,
    /// 当前歌词行解密动画已播放时长（秒）。
    lyric_anim_elapsed: f64,
    /// 歌词相对媒体进度的校准偏移（毫秒；正值提前）。
    lyric_offset_ms: i64,
    /// 收起态胶囊为容纳歌词而增加的宽度弹簧（0 = 默认 144 宽）。
    lyric_spread: Spring,
    /// 长歌词跑马灯滚动周期内的相位（秒）。
    lyric_scroll_phase: f32,
    /// 专辑封面主题色（[主色, 辅助色]，线性 RGB 0..1），随换歌平滑过渡。
    accent_current: Option<[[f32; 3]; 2]>,
    accent_target: Option<[[f32; 3]; 2]>,
}

impl UiState {
    pub fn new() -> Self {
        Self {
            light: false,
            expanded: false,
            hover: None,
            pressed: None,
            expand_w: Spring::new(0.0),
            expand_h: Spring::new(0.0),
            appear: Spring::new(1.0),
            avoid: Spring::new(0.0),
            hover_spring: Spring::new(0.0),
            press_spring: Spring::new(0.0),
            clock: Clock::now(),
            media: MediaSnapshot::default(),
            media_title_compact: String::new(),
            media_title_full: String::new(),
            title_width: 0.0,
            title_measured: String::new(),
            title_scroll_phase: 0.0,
            title_scroll_offset: 0.0,
            media_artist_full: String::new(),
            media_presence: Spring::new(0.0),
            media_position_ms: 0.0,
            spectrum_target: [0.0; SPECTRUM_BANDS],
            spectrum_display: [0.0; SPECTRUM_BANDS],
            spectrum_peaks: [0.0; SPECTRUM_BANDS],
            spectrum_hold: [0.0; SPECTRUM_BANDS],
            hover_prev: Spring::new(0.0),
            press_prev: Spring::new(0.0),
            hover_play: Spring::new(0.0),
            press_play: Spring::new(0.0),
            hover_next: Spring::new(0.0),
            press_next: Spring::new(0.0),
            hover_progress: Spring::new(0.0),
            dragging_progress: false,
            drag_ratio: 0.0,
            drag_position_ms: 0.0,
            drag_time_label: String::new(),
            island_lyrics: true,
            show_audio_spectrum: true,
            lyric_line: String::new(),
            lyric_line_start: 0,
            lyric_line_end_ms: 0,
            lyric_line_words: Vec::new(),
            lyric_seed: 0,
            lyric_collapsed_text: String::new(),
            lyric_collapsed_slots: Vec::new(),
            lyric_collapsed_width: 0.0,
            lyric_expanded_text: String::new(),
            lyric_expanded_slots: Vec::new(),
            lyric_expanded_width: 0.0,
            lyric_layout_pending: false,
            lyric_anim_elapsed: DECRYPT_SECS,
            lyric_offset_ms: 0,
            lyric_spread: Spring::new(0.0),
            lyric_scroll_phase: 0.0,
            accent_current: None,
            accent_target: None,
        }
    }

    /// 离屏预览：`collapsed` / `expanded` / `media-collapsed` / `media-expanded` /
    /// `media-expanded-art`；名称含 `lyrics` 时加载示例歌词（灵动岛内歌词模式），
    /// 含 `decrypt` 时停在解密动画中段；前置 `light-` 可预览亮色主题。
    pub fn preview(mode: &str) -> Self {
        let light = mode.starts_with("light-");
        let mode = mode.strip_prefix("light-").unwrap_or(mode);
        let expanded = mode.contains("expanded");
        let with_media = mode.starts_with("media");
        let with_lyrics = mode.contains("lyrics");
        let mut state = Self::new();
        state.light = light;
        state.expanded = expanded;
        state.expand_w = Spring::new(if expanded { 1.0 } else { 0.0 });
        state.expand_h = Spring::new(if expanded { 1.0 } else { 0.0 });
        state.appear = Spring::new(1.0);
        if mode.contains("avoided") {
            state.avoid = Spring::new(1.0);
        }
        if with_media {
            let artwork = if mode.contains("art") {
                Some(preview_artwork())
            } else {
                None
            };
            let source_icon = if mode.contains("source-icon") {
                super::app_icon::load_app_icon("MSEdge", 0x7072_7669_636F_6E31)
            } else {
                None
            };
            let accent = artwork
                .as_ref()
                .and_then(super::accent::extract_image_accent)
                .or_else(|| {
                    source_icon
                        .as_ref()
                        .and_then(super::accent::extract_image_accent)
                });
            state.set_media(MediaSnapshot {
                active: true,
                title: "夜曲".to_string(),
                artist: "周杰伦".to_string(),
                album: String::new(),
                playing: true,
                position_ms: 75_000,
                duration_ms: 226_000,
                can_prev: true,
                can_next: true,
                can_seek: true,
                artwork,
                accent,
                source_icon,
                lyric_position_offset_ms: 0,
                lyrics: with_lyrics.then(|| {
                    let mut lyrics = super::lyrics::mock_lyrics(226_000);
                    if mode.contains("long") {
                        for line in &mut lyrics.lines {
                            line.text =
                                "Was that saying writes and found out the truth behind my eyes"
                                    .to_string();
                        }
                    }
                    Arc::new(lyrics)
                }),
            });
            state.media_presence = Spring::new(1.0);
            // 仅离屏预览使用：提供一张静态示例频谱便于检查右侧频谱与占位均衡器绘制；
            // 运行时频谱完全由 WASAPI 回环采集 + FFT 的真实数据驱动。
            let preview = preview_spectrum();
            state.spectrum_target = preview;
            state.spectrum_display = preview;
            state.spectrum_peaks = std::array::from_fn(|index| (preview[index] + 0.08).min(1.0));
            if with_lyrics {
                state.lyric_anim_elapsed = if mode.contains("decrypt") {
                    DECRYPT_SECS * 0.42
                } else {
                    DECRYPT_SECS
                };
                if mode.contains("long") {
                    state.lyric_scroll_phase = 2.0;
                }
            }
        }
        state
    }

    pub fn set_theme(&mut self, light: bool) {
        self.light = light;
    }

    fn palette(&self) -> Palette {
        crate::theme::palette(self.light)
    }

    /// 切换歌词显示位置：`Island` 在灵动岛窗口内渲染并清空独立窗口，
    /// `Overlay` 恢复显示独立顶层歌词胶囊。返回状态是否发生变化。
    pub fn set_lyrics_display_mode(&mut self, mode: LyricsDisplayMode) -> bool {
        let enabled = mode == LyricsDisplayMode::Island;
        if self.island_lyrics == enabled {
            return false;
        }
        self.island_lyrics = enabled;
        if enabled {
            let position = self.lyric_lookup_position_ms();
            self.sync_lyric_line(position);
        } else {
            self.clear_lyrics();
        }
        true
    }

    /// 离屏预览/测试：测量标题与歌词排版后，把歌词宽度弹簧直接对齐目标宽度。
    pub fn prepare_preview(&mut self, gfx: &Gfx) {
        self.refresh_media_metrics(gfx);
        let target = self.lyric_capsule_width() - COLLAPSED_W;
        self.lyric_spread.snap(target);
        if let Some(target) = self.accent_target {
            self.accent_current = Some(target);
        }
    }

    /// 设置歌词偏移校准（毫秒；正值歌词提前），立即按新位置重选当前行。
    pub fn set_lyric_offset_ms(&mut self, offset_ms: i64) -> bool {
        if self.lyric_offset_ms == offset_ms {
            return false;
        }
        self.lyric_offset_ms = offset_ms;
        let position = self.lyric_lookup_position_ms();
        self.sync_lyric_line(position)
    }

    fn accent_color(&self) -> Option<Color> {
        self.accent_current
            .map(|accent| Color::new(accent[0][0], accent[0][1], accent[0][2], 1.0))
    }

    fn accent_gradient(&self) -> Option<(Color, Color)> {
        let current = self.accent_current?;
        let primary = Color::new(current[0][0], current[0][1], current[0][2], 1.0);
        let secondary = Color::new(current[1][0], current[1][1], current[1][2], 1.0);
        // 浅色主题适度压暗保证白色图标/进度条对比度；暗色主题提亮起点、略压终点。
        let (start, end) = if self.light {
            (
                primary.mix(Color::rgb(0x000000), 0.10),
                secondary.mix(Color::rgb(0x000000), 0.18),
            )
        } else {
            (
                primary.mix(Color::rgb(0xFFFFFF), 0.14),
                secondary.mix(Color::rgb(0x000000), 0.08),
            )
        };
        Some((start, end))
    }

    /// 与媒体主色配套的歌词高亮色：浅色主题压暗、暗色主题提亮，保持可读对比度。
    fn lyric_highlight_color(&self, palette: &Palette) -> Color {
        match self.accent_color() {
            Some(color) if self.light => color.mix(Color::rgb(0x000000), 0.28),
            Some(color) => color.mix(Color::rgb(0xFFFFFF), 0.42),
            None => palette.lyric,
        }
    }

    fn fill_accent_rect(&self, g: &Gfx, rect: Rect, radius: f32, alpha: f32) {
        if let Some((start, end)) = self.accent_gradient() {
            g.fill_gradient_round_rect(rect, radius, alpha, start, end);
        } else {
            g.fill_accent_round_rect(rect, radius, alpha);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn media_glow(
        &self,
        g: &Gfx,
        cx: f32,
        cy: f32,
        rx: f32,
        ry: f32,
        opacity: f32,
        fallback: GlowKind,
    ) {
        if let Some(color) = self.accent_color() {
            g.glow_tinted(cx, cy, rx, ry, color, opacity * 1.1);
        } else {
            g.glow(cx, cy, rx, ry, fallback, opacity);
        }
    }

    /// 把进度位置（毫秒）换算为歌词查找位置：叠加用户校准偏移与播放器试听片段起点。
    fn lyric_lookup_for(&self, position_ms: f32) -> u64 {
        (position_ms.max(0.0).round() as i64
            + self.lyric_offset_ms
            + self.media.lyric_position_offset_ms as i64)
            .max(0) as u64
    }

    fn lyric_lookup_position_ms(&self) -> u64 {
        let position = if self.dragging_progress {
            self.drag_position_ms
        } else {
            self.media_position_ms
        };
        self.lyric_lookup_for(position)
    }

    /// 收起态歌词胶囊右侧为频谱预留的宽度（关闭频谱时恢复原布局）。
    fn lyric_spectrum_reserve(&self) -> f32 {
        if self.show_audio_spectrum && self.island_lyrics && !self.lyric_collapsed_text.is_empty() {
            LYRIC_SPECTRUM_GAP + LYRIC_SPECTRUM_W
        } else {
            0.0
        }
    }

    /// 收起态歌词文本可视宽度（为右侧频谱让出空间；关闭频谱时与旧版一致）。
    fn island_lyric_max_text_w(&self) -> f32 {
        (ISLAND_LYRIC_MAX_TEXT_W - self.lyric_spectrum_reserve()).max(40.0)
    }

    /// 收起态胶囊为显示当前歌词行所需宽度（无歌词时即默认 144）。
    fn lyric_capsule_width(&self) -> f32 {
        if self.island_lyrics && !self.lyric_collapsed_text.is_empty() {
            (LYRIC_SIDE_PADDING * 2.0
                + LYRIC_TILE_SIZE
                + LYRIC_TILE_GAP
                + self
                    .lyric_collapsed_width
                    .min(self.island_lyric_max_text_w())
                + self.lyric_spectrum_reserve())
            .clamp(COLLAPSED_W, EXPANDED_W)
        } else {
            COLLAPSED_W
        }
    }

    fn show_island_lyric(&self) -> bool {
        self.island_lyrics
            && !self.lyric_collapsed_text.is_empty()
            && !self.lyric_collapsed_slots.is_empty()
    }

    fn collapsed_lyric_marquee_active(&self) -> bool {
        self.show_island_lyric()
            && self.lyric_collapsed_width > self.island_lyric_max_text_w() + 0.5
    }

    fn expanded_lyric_marquee_active(&self) -> bool {
        self.show_island_lyric()
            && !self.lyric_expanded_text.is_empty()
            && self.lyric_expanded_width > EXPANDED_LYRIC_MAX_TEXT_W + 0.5
    }

    fn lyric_marquee_active(&self) -> bool {
        if self.expanded {
            self.expanded_lyric_marquee_active()
        } else {
            self.collapsed_lyric_marquee_active()
        }
    }

    /// 当前显示行滚动到末尾的最大偏移与单程时长。
    fn lyric_marquee_params(&self, collapsed: bool) -> (f32, f32) {
        let max_offset = if collapsed {
            self.lyric_collapsed_width - self.island_lyric_max_text_w() + LYRIC_MARQUEE_END_GAP
        } else {
            self.lyric_expanded_width - EXPANDED_LYRIC_MAX_TEXT_W + LYRIC_MARQUEE_END_GAP
        };
        if max_offset <= 0.0 {
            return (0.0, 0.6);
        }
        (max_offset, (max_offset / LYRIC_MARQUEE_SPEED).max(0.6))
    }

    /// 收起态或展开态针对可视宽度的滚动偏移；未溢出时固定为 0。
    fn lyric_scroll_offset(&self, collapsed: bool) -> f32 {
        if !(if collapsed {
            self.collapsed_lyric_marquee_active()
        } else {
            self.expanded_lyric_marquee_active()
        }) {
            return 0.0;
        }
        let (max_offset, scroll_time) = self.lyric_marquee_params(collapsed);
        title_marquee_offset(self.lyric_scroll_phase, max_offset, scroll_time)
    }

    fn clear_lyrics(&mut self) {
        self.lyric_line.clear();
        self.lyric_line_start = 0;
        self.lyric_line_end_ms = 0;
        self.lyric_line_words.clear();
        self.lyric_seed = 0;
        self.lyric_collapsed_text.clear();
        self.lyric_collapsed_slots.clear();
        self.lyric_collapsed_width = 0.0;
        self.lyric_expanded_text.clear();
        self.lyric_expanded_slots.clear();
        self.lyric_expanded_width = 0.0;
        self.lyric_layout_pending = false;
        self.lyric_anim_elapsed = DECRYPT_SECS;
        self.lyric_scroll_phase = 0.0;
    }

    /// 根据播放位置选取当前歌词行；换行时重置解密动画并标记等待排版。
    fn sync_lyric_line(&mut self, position_ms: u64) -> bool {
        let next = if self.island_lyrics && self.media.active {
            self.media
                .lyrics
                .as_ref()
                .and_then(|lyrics| lyrics.line_at(position_ms))
                .filter(|line| !line.text.trim().is_empty())
                .map(|line| {
                    (
                        line.start_ms,
                        line.end_ms,
                        line.text.clone(),
                        line.words.clone(),
                    )
                })
        } else {
            None
        };
        let Some((start_ms, end_ms, text, words)) = next else {
            let had_line = !self.lyric_line.is_empty() || !self.lyric_collapsed_text.is_empty();
            if had_line {
                self.clear_lyrics();
            }
            return had_line;
        };
        if self.lyric_line != text || self.lyric_line_start != start_ms {
            self.lyric_line = text.clone();
            self.lyric_line_start = start_ms;
            self.lyric_line_end_ms = end_ms;
            self.lyric_line_words = words;
            self.lyric_seed = line_seed(start_ms, &text);
            self.lyric_anim_elapsed = 0.0;
            self.lyric_layout_pending = true;
            self.lyric_scroll_phase = 0.0;
            true
        } else {
            false
        }
    }

    /// 当前播放位置相对歌词时间轴（含用户校准偏移与试听片段起点）。
    fn karaoke_state(&self) -> KaraokeState<'_> {
        KaraokeState {
            position_ms: self.lyric_lookup_position_ms(),
            line_start_ms: self.lyric_line_start,
            line_end_ms: self.lyric_line_end_ms,
            words: &self.lyric_line_words,
        }
    }

    /// 尺寸/DPI 或绘制表面重建后，强制下一次测量重新排版歌词。
    pub fn invalidate_lyric_layout(&mut self) {
        if !self.lyric_line.is_empty() {
            self.lyric_layout_pending = true;
        }
    }

    fn rebuild_lyric_layout(&mut self, gfx: &Gfx) {
        if self.lyric_line.is_empty() {
            self.lyric_collapsed_text.clear();
            self.lyric_collapsed_slots.clear();
            self.lyric_collapsed_width = 0.0;
            self.lyric_expanded_text.clear();
            self.lyric_expanded_slots.clear();
            self.lyric_expanded_width = 0.0;
            return;
        }
        // 完整保留歌词文本（不再预先省略）：超出视口时由跑马灯滚动展示末尾。
        let full_text = self.lyric_line.trim().to_string();
        if full_text.is_empty() {
            self.lyric_collapsed_text.clear();
            self.lyric_collapsed_slots.clear();
            self.lyric_collapsed_width = 0.0;
            self.lyric_expanded_text.clear();
            self.lyric_expanded_slots.clear();
            self.lyric_expanded_width = 0.0;
            return;
        }
        let (slots, width) = layout_slots(gfx, &full_text, ISLAND_LYRIC_FONT);
        self.lyric_collapsed_text = full_text.clone();
        self.lyric_collapsed_slots = slots;
        self.lyric_collapsed_width = width;

        let (slots, width) = layout_slots(gfx, &full_text, EXPANDED_LYRIC_FONT);
        self.lyric_expanded_text = full_text;
        self.lyric_expanded_slots = slots;
        self.lyric_expanded_width = width;
    }

    /// 从全屏自动隐藏恢复时重播顶部滑入动画，并清理可能残留的悬停/按压状态。
    pub fn restart_appear(&mut self) {
        self.appear.snap(0.0);
        self.appear.target = 1.0;
        self.avoid.snap(0.0);
        self.hover = None;
        self.pressed = None;
    }

    pub fn on_show(&mut self, expand: bool) {
        self.expanded = expand;
        self.expand_w.snap(0.0);
        self.expand_w.target = if expand { 1.0 } else { 0.0 };
        self.expand_h.snap(0.0);
        self.expand_h.target = if expand { 1.0 } else { 0.0 };
        self.appear.snap(0.0);
        self.appear.target = 1.0;
        self.avoid.snap(0.0);
        self.hover = None;
        self.pressed = None;
        self.hover_spring.snap(0.0);
        self.press_spring.snap(0.0);
        self.media_presence
            .snap(if self.media.active { 1.0 } else { 0.0 });
        self.hover_prev.snap(0.0);
        self.press_prev.snap(0.0);
        self.hover_play.snap(0.0);
        self.press_play.snap(0.0);
        self.hover_next.snap(0.0);
        self.press_next.snap(0.0);
        self.hover_progress.snap(0.0);
        self.title_scroll_phase = 0.0;
        self.title_scroll_offset = 0.0;
        self.cancel_drag();
        self.refresh_clock();
    }

    pub fn on_hide(&mut self) {
        self.hover = None;
        self.pressed = None;
        self.hover_progress.snap(0.0);
        self.title_scroll_phase = 0.0;
        self.title_scroll_offset = 0.0;
        self.cancel_drag();
    }

    /// 开始隐藏：保持当前形态，让 `appear` 弹簧把灵动岛向上滑出并淡出。
    pub fn begin_hide(&mut self) {
        self.on_hide();
        self.appear.target = 0.0;
    }

    /// 隐藏滑出动画是否已经落到屏幕顶边之外。
    pub fn hide_settled(&self) -> bool {
        self.appear.value.abs() < 0.001 && self.appear.velocity.abs() < 0.004
    }

    /// 隐藏动画中途被重新显示时，从当前位置弹回而不是重新从顶部滑入。
    pub fn cancel_hide(&mut self) {
        self.appear.target = 1.0;
    }

    /// 隐藏动画结束：把形态复位到收起态并清空残余弹簧状态，等待下次 `on_show`。
    pub fn finish_hide(&mut self) {
        self.on_hide();
        self.expanded = false;
        self.expand_w.snap(0.0);
        self.expand_h.snap(0.0);
        self.appear.snap(0.0);
        self.avoid.snap(0.0);
        self.cancel_press();
    }

    pub fn cancel_press(&mut self) {
        self.pressed = None;
        if self.dragging_progress {
            self.cancel_drag();
            if self.media.duration_ms > 0 {
                self.media_position_ms = self.media.position_ms as f32;
            }
        }
    }

    fn cancel_drag(&mut self) {
        self.dragging_progress = false;
        self.drag_ratio = 0.0;
        self.drag_position_ms = 0.0;
        self.drag_time_label.clear();
    }

    pub fn refresh_clock(&mut self) -> bool {
        let clock = Clock::now();
        if clock.time != self.clock.time
            || clock.date != self.clock.date
            || clock.weekday != self.clock.weekday
        {
            self.clock = clock;
            true
        } else {
            false
        }
    }

    /// 接收 SMTC 媒体快照；返回视觉状态是否发生变化。
    pub fn set_media(&mut self, snapshot: MediaSnapshot) -> bool {
        if snapshot.active {
            if snapshot == self.media {
                return false;
            }
            let track_changed = snapshot.title != self.media.title
                || snapshot.artist != self.media.artist
                || snapshot.duration_ms != self.media.duration_ms;
            let lyrics_changed = self.media.lyrics != snapshot.lyrics;
            let accent_changed = self.media.accent != snapshot.accent;
            if track_changed && self.dragging_progress {
                self.cancel_drag();
            }
            let position = snapshot.position_ms as f32;
            let duration = snapshot.duration_ms;
            self.media = snapshot;
            if accent_changed {
                match self.media.accent {
                    Some(accent) => {
                        let to_float = |rgb: [u8; 3]| {
                            [
                                rgb[0] as f32 / 255.0,
                                rgb[1] as f32 / 255.0,
                                rgb[2] as f32 / 255.0,
                            ]
                        };
                        let target = [to_float(accent.primary), to_float(accent.secondary)];
                        if self.accent_current.is_none() {
                            self.accent_current = Some(crate::theme::brand_accent());
                        }
                        self.accent_target = Some(target);
                    }
                    None => {
                        self.accent_target = None;
                        self.accent_current = None;
                    }
                }
            }
            if track_changed || lyrics_changed {
                self.clear_lyrics();
            }
            if track_changed {
                self.media_title_compact = truncate_display(&self.media.title, 6.8);
                self.media_title_full = self.media.title.trim().to_string();
                self.title_width = 0.0;
                self.title_measured.clear();
                self.title_scroll_phase = 0.0;
                self.title_scroll_offset = 0.0;
                let artist = if self.media.artist.is_empty() {
                    "未知艺术家"
                } else {
                    self.media.artist.as_str()
                };
                self.media_artist_full = truncate_display(artist, 13.0);
            }
            if !self.dragging_progress {
                self.media_position_ms = if duration > 0 {
                    position.clamp(0.0, duration as f32)
                } else {
                    0.0
                };
            }
            let position_ms = self.lyric_lookup_position_ms();
            self.sync_lyric_line(position_ms);
            true
        } else {
            if !self.media.active {
                return false;
            }
            // 保留最后一次的曲目文字用于淡出，只关闭活动/播放/进度/封面。
            self.media.active = false;
            self.media.playing = false;
            self.media.position_ms = 0;
            self.media.duration_ms = 0;
            self.media.artwork = None;
            self.media.lyrics = None;
            self.media.accent = None;
            self.media.lyric_position_offset_ms = 0;
            self.accent_target = None;
            self.accent_current = None;
            self.media_position_ms = 0.0;
            self.clear_audio_spectrum();
            self.clear_lyrics();
            self.title_scroll_phase = 0.0;
            self.title_scroll_offset = 0.0;
            self.hover_progress.snap(0.0);
            self.cancel_drag();
            true
        }
    }

    /// 使用当前渲染上下文测量标题真实宽度，并生成折叠态自适应省略标题。
    ///
    /// 只在曲目切换后首次调用（或标题变化后）真正测量；播放位置快照刷新不会重复排版。
    /// 展开态若完整标题宽度超过 [`TITLE_VIEW_WIDTH`]，绘制时改为平滑滚动显示完整标题。
    pub fn refresh_media_metrics(&mut self, gfx: &Gfx) {
        let title = self.media.title.trim();
        if self.title_measured != title || (!title.is_empty() && self.title_width <= 0.0) {
            self.title_measured.clear();
            self.title_measured.push_str(title);
            self.title_width = gfx.measure_text(title, Font::TitleLarge, 100_000.0).width;
            self.media_title_compact = fit_text_ellipsis(gfx, title, Font::Emphasis, 88.0);
        }
        if self.lyric_layout_pending {
            self.rebuild_lyric_layout(gfx);
            self.lyric_layout_pending = false;
        }
    }

    fn title_marquee_active(&self) -> bool {
        self.expanded && self.media.active && self.title_width > TITLE_VIEW_WIDTH + 0.5
    }

    pub fn media_needs_animation(&self) -> bool {
        self.media.active && (self.media.playing || self.spectrum_needs_animation())
    }

    /// 当前是否有正在播放的媒体（频谱只在真实播放中驱动界面跳动）。
    pub fn is_media_playing(&self) -> bool {
        self.media.active && self.media.playing
    }

    /// 是否显示真实音频频谱（默认开启）。
    pub fn show_audio_spectrum(&self) -> bool {
        self.show_audio_spectrum
    }

    /// 切换真实音频频谱显示；返回状态是否变化。关闭时清空频谱并停止跳动显示。
    pub fn set_show_audio_spectrum(&mut self, enabled: bool) -> bool {
        if self.show_audio_spectrum == enabled {
            return false;
        }
        self.show_audio_spectrum = enabled;
        if !enabled {
            self.clear_audio_spectrum();
        }
        self.lyric_scroll_phase = 0.0;
        true
    }

    /// 写入最新真实音频频谱目标（16 段电平，0..=1）；实际柱高由
    /// [`UiState::advance_media_phase`] 按快起慢落平滑并追踪峰值。
    pub fn set_audio_spectrum(&mut self, bands: [f32; SPECTRUM_BANDS]) {
        for (target, value) in self.spectrum_target.iter_mut().zip(bands) {
            *target = if value.is_finite() {
                value.clamp(0.0, 1.0)
            } else {
                0.0
            };
        }
    }

    fn clear_audio_spectrum(&mut self) {
        self.spectrum_target = [0.0; SPECTRUM_BANDS];
        self.spectrum_display = [0.0; SPECTRUM_BANDS];
        self.spectrum_peaks = [0.0; SPECTRUM_BANDS];
        self.spectrum_hold = [0.0; SPECTRUM_BANDS];
    }

    fn spectrum_needs_animation(&self) -> bool {
        self.spectrum_target.iter().any(|&value| value > 0.004)
            || self.spectrum_display.iter().any(|&value| value > 0.004)
            || self.spectrum_peaks.iter().any(|&value| value > 0.012)
    }

    /// 约 33ms 轻量媒体定时器回调：推进真实频谱的平滑/峰值回落，并在本地平滑推进播放进度与当前歌词行。
    pub fn advance_media_phase(&mut self, dt: f32) {
        let dt = dt.clamp(0.0, 0.25);
        if self.media.active && self.media.playing {
            if !self.dragging_progress && self.media.duration_ms > 0 {
                self.media_position_ms =
                    (self.media_position_ms + dt * 1000.0).min(self.media.duration_ms as f32);
            }
            if !self.dragging_progress {
                let position = self.lyric_lookup_position_ms();
                self.sync_lyric_line(position);
            }
        }
        self.advance_spectrum(dt);
    }

    fn advance_spectrum(&mut self, dt: f32) {
        for index in 0..SPECTRUM_BANDS {
            let target = self.spectrum_target[index].clamp(0.0, 1.0);
            let current = self.spectrum_display[index];
            // 快起慢落：起音快速跟上真实电平，回落指数衰减，避免频谱闪断。
            let rate = if target > current { 38.0 } else { 9.0 };
            let factor = 1.0 - (-dt * rate).exp();
            let mut next = (current + (target - current) * factor).clamp(0.0, 1.0);
            if next < 0.006 {
                next = 0.0;
            }
            self.spectrum_display[index] = next;
            if next >= self.spectrum_peaks[index] {
                self.spectrum_peaks[index] = next;
                self.spectrum_hold[index] = SPECTRUM_PEAK_HOLD_SECS;
            } else if self.spectrum_hold[index] > 0.0 {
                self.spectrum_hold[index] -= dt;
            } else {
                self.spectrum_peaks[index] =
                    (self.spectrum_peaks[index] - dt * SPECTRUM_PEAK_FALL_SPEED).max(next);
            }
        }
    }

    pub fn is_expanded(&self) -> bool {
        self.expanded
    }

    pub fn expand(&mut self) {
        if !self.expanded {
            self.expanded = true;
            self.expand_w.target = 1.0;
            self.expand_h.target = 1.0;
        }
        self.avoid.target = 0.0;
        self.hover = None;
        self.pressed = None;
    }

    pub fn collapse(&mut self) {
        self.expanded = false;
        self.expand_w.target = 0.0;
        self.expand_h.target = 0.0;
        self.avoid.target = 0.0;
        self.hover = None;
        self.pressed = None;
        self.hover_progress.snap(0.0);
        self.title_scroll_phase = 0.0;
        self.title_scroll_offset = 0.0;
        self.cancel_drag();
    }

    /// 设置鼠标自动避让：`true` 向上收缩只保留贴顶极小边界，`false` 正常向下显示。
    pub fn set_avoided(&mut self, avoided: bool) {
        self.avoid.target = if avoided { 1.0 } else { 0.0 };
        if avoided {
            self.hover = None;
        }
    }

    /// 当前避让目标是否为「已收缩」（向上移动判定使用，避免弹簧滞后误判）。
    pub fn is_avoiding(&self) -> bool {
        self.avoid.target > 0.5
    }

    /// 当前避让位移（DIP）：收起态高度与保留边界高度之差乘避让进度。
    pub fn avoid_shift(&self) -> f32 {
        self.avoid.value.clamp(0.0, 1.0) * (COLLAPSED_H - AVOID_SLIVER_H)
    }

    /// 展开态目标宽度：时钟态 384；媒体态开启频谱时随媒体出现过渡到 480，关闭频谱时保持 384。
    fn expanded_target_width(&self) -> f32 {
        let media_w = if self.show_audio_spectrum {
            MEDIA_EXPANDED_W
        } else {
            EXPANDED_W
        };
        EXPANDED_W + (media_w - EXPANDED_W) * self.media_presence.value.clamp(0.0, 1.0)
    }

    /// 当前弹簧插值下的灵动岛逻辑尺寸（顶部中心保持不动，可轻微过冲回弹）。
    pub fn window_size(&self) -> (f32, f32) {
        let ew = self.expand_w.value.clamp(-0.08, 1.12);
        let eh = self.expand_h.value.clamp(-0.08, 1.12);
        let collapsed_w =
            (COLLAPSED_W + self.lyric_spread.value).clamp(COLLAPSED_W - 6.0, EXPANDED_W);
        (
            collapsed_w + (self.expanded_target_width() - collapsed_w) * ew,
            COLLAPSED_H + (EXPANDED_H - COLLAPSED_H) * eh,
        )
    }

    /// 灵动岛在固定透明画布内的左上角（水平居中、贴画布顶部）。
    pub fn island_origin(&self) -> (f32, f32) {
        let (width, _) = self.window_size();
        ((CANVAS_W - width) * 0.5, 0.0)
    }

    pub fn wants_hand(&self) -> bool {
        match self.hover {
            Some(Hit::MediaProgress) => self.media.can_seek && self.media.duration_ms > 0,
            Some(_) => true,
            None => false,
        }
    }

    /// 展开内容在灵动岛局部坐标系中的位置（含入场位移）。
    fn expanded_rect(&self) -> Rect {
        let (island_w, island_h) = self.window_size();
        let progress = smoothstep(0.28, 0.96, self.expand_h.value.clamp(0.0, 1.0));
        let expanded_w = if self.media.active && self.show_audio_spectrum {
            MEDIA_EXPANDED_W
        } else {
            EXPANDED_W
        };
        let ex = (island_w - expanded_w) * 0.5;
        let ey = (island_h - EXPANDED_H) * 0.5;
        let slide = (1.0 - ease_out_cubic(progress)) * 7.0;
        Rect::new(ex, ey + slide, expanded_w, EXPANDED_H)
    }

    fn media_control_rects(ex: f32, ey: f32) -> (Rect, Rect, Rect) {
        let cy = ey + 47.0;
        (
            Rect::new(ex + 262.0, cy - 15.0, 30.0, 30.0),
            Rect::new(ex + 300.0, cy - 18.0, 36.0, 36.0),
            Rect::new(ex + 344.0, cy - 15.0, 30.0, 30.0),
        )
    }

    /// 展开媒体态右侧真实音频频谱的绘制矩形（与按钮组之间由竖线分隔）。
    fn spectrum_rect(ex: f32, ey: f32) -> Rect {
        Rect::new(ex + SPECTRUM_X, ey + SPECTRUM_Y, SPECTRUM_W, SPECTRUM_H)
    }

    fn progress_track_rect(ex: f32, ey: f32) -> Rect {
        Rect::new(ex + 92.0, ey + 66.5, 160.0, 4.0)
    }

    /// 进度条命中区域比 4px 轨道更大，方便拖动；与按钮区域不重叠。
    fn progress_hit_rect(ex: f32, ey: f32) -> Rect {
        Rect::new(ex + 86.0, ey + 55.0, 172.0, 25.0)
    }

    fn hit_test(&self, x: f32, y: f32) -> Option<Hit> {
        let (width, height) = self.window_size();
        let (ox, oy) = self.island_origin();
        let avoid_shift = self.avoid_shift();
        // 向上避让时只保留贴顶极小边界可命中，其余透明区域穿透给下层窗口。
        let visible_h = (height - avoid_shift).max(0.0);
        if !Rect::new(ox, oy, width, visible_h).contains(x, y) {
            return None;
        }
        if self.expanded
            && self.media.active
            && self.expand_w.value > 0.86
            && self.media_presence.value > 0.7
        {
            let rect = self.expanded_rect();
            let local_x = x - ox;
            let local_y = y - oy + avoid_shift;
            let (prev, play, next) = Self::media_control_rects(rect.x, rect.y);
            if prev.contains(local_x, local_y) {
                return Some(Hit::MediaPrev);
            }
            if play.contains(local_x, local_y) {
                return Some(Hit::MediaPlayPause);
            }
            if next.contains(local_x, local_y) {
                return Some(Hit::MediaNext);
            }
            let progress = Self::progress_hit_rect(rect.x, rect.y);
            if progress.contains(local_x, local_y) {
                return Some(Hit::MediaProgress);
            }
        }
        Some(Hit::Island)
    }

    pub fn contains_point(&self, x: f32, y: f32) -> bool {
        self.hit_test(x, y).is_some()
    }

    pub fn pointer_moved(&mut self, pos: Option<(f32, f32)>) -> bool {
        if self.dragging_progress {
            let changed = pos.map(|(x, _)| self.update_drag(x)).unwrap_or(false);
            let hover = Some(Hit::MediaProgress);
            let hover_changed = self.hover != hover;
            self.hover = hover;
            return changed || hover_changed;
        }
        let hover = pos.and_then(|(x, y)| self.hit_test(x, y));
        if self.hover != hover {
            self.hover = hover;
            true
        } else {
            false
        }
    }

    pub fn mouse_down(&mut self, x: f32, y: f32) -> bool {
        let hit = self.hit_test(x, y);
        self.pressed = hit;
        self.hover = hit;
        if hit == Some(Hit::MediaProgress) && self.media.duration_ms > 0 && self.media.can_seek {
            self.cancel_drag();
            self.dragging_progress = true;
            self.update_drag(x);
        }
        hit.is_some()
    }

    /// 返回需要发送给媒体工作线程的命令（点击岛自身展开/收起时返回 None）。
    pub fn mouse_up(&mut self, x: f32, y: f32) -> Option<MediaCommand> {
        if self.dragging_progress {
            self.pressed.take();
            self.update_drag(x);
            self.dragging_progress = false;
            let duration = self.media.duration_ms;
            let target = self.drag_position_ms.round().clamp(0.0, duration as f32) as u64;
            self.media_position_ms = target as f32;
            self.drag_time_label.clear();
            self.drag_ratio = 0.0;
            self.hover = self.hit_test(x, y);
            if duration > 0 && self.media.active && self.media.can_seek {
                return Some(MediaCommand::Seek(target));
            }
            return None;
        }
        let hit = self.hit_test(x, y);
        let pressed = self.pressed.take();
        self.hover = hit;
        if pressed.is_none() || pressed != hit {
            return None;
        }
        match hit {
            Some(Hit::Island) => {
                if self.expanded {
                    self.collapse();
                } else {
                    self.expand();
                }
                None
            }
            Some(Hit::MediaPrev) => {
                if self.media.can_prev {
                    Some(MediaCommand::Previous)
                } else {
                    None
                }
            }
            Some(Hit::MediaPlayPause) => Some(MediaCommand::Toggle),
            Some(Hit::MediaNext) => {
                if self.media.can_next {
                    Some(MediaCommand::Next)
                } else {
                    None
                }
            }
            Some(Hit::MediaProgress) | None => None,
        }
    }

    fn update_drag(&mut self, x: f32) -> bool {
        let (ox, _) = self.island_origin();
        let rect = self.expanded_rect();
        let track = Self::progress_track_rect(rect.x, rect.y);
        let local_x = x - ox;
        let ratio = ((local_x - track.x) / track.w).clamp(0.0, 1.0);
        let duration = self.media.duration_ms;
        let position = (ratio * duration as f32)
            .round()
            .clamp(0.0, duration as f32);
        let label = format!(
            "{} / {}",
            format_time(position as u64),
            format_time(duration)
        );
        let changed = (ratio - self.drag_ratio).abs() > 0.0001
            || label != self.drag_time_label
            || self.drag_time_label.is_empty();
        self.drag_ratio = ratio;
        self.drag_position_ms = position;
        self.drag_time_label = label;
        let lookup = self.lyric_lookup_for(self.drag_position_ms);
        let lyric_changed = self.sync_lyric_line(lookup);
        changed || lyric_changed
    }

    pub fn progress_ratio(&self) -> f32 {
        if !self.media.active {
            return 0.0;
        }
        if self.dragging_progress {
            return self.drag_ratio.clamp(0.0, 1.0);
        }
        if self.media.duration_ms == 0 {
            return 0.0;
        }
        (self.media_position_ms / self.media.duration_ms as f32).clamp(0.0, 1.0)
    }

    pub fn step(&mut self, dt: f32) -> bool {
        let mut active = false;
        let target = if self.expanded { 1.0 } else { 0.0 };
        self.expand_w.target = target;
        self.expand_h.target = target;
        // 宽度先拉开（更硬更弹），高度稍慢跟随，形成灵动岛式的错频拉伸。
        active |= self.expand_w.step(dt, 520.0, 32.0);
        active |= self.expand_h.step(dt, 330.0, 25.0);
        active |= self.appear.step(dt, 380.0, 26.0);
        active |= self.avoid.step(dt, 520.0, 36.0);

        // 歌词宽度弹簧：收起态按当前行宽度平滑展开/收窄；展开态不可见，直接对齐目标。
        let lyric_target = self.lyric_capsule_width() - COLLAPSED_W;
        if self.expanded {
            self.lyric_spread.snap(lyric_target);
        } else {
            active |= self.lyric_spread.step_toward(lyric_target, dt, 420.0, 32.0);
        }
        if self.lyric_anim_elapsed < DECRYPT_SECS {
            self.lyric_anim_elapsed = (self.lyric_anim_elapsed + dt as f64).min(DECRYPT_SECS);
            active = true;
        }
        // 超宽歌词在可视视口内平滑来回滚动；起始停顿 1.2s 晚于解密动画 0.65s，
        // 因此整行解锁完成后才开始移动，末尾字符也能完整露出。
        // 光标悬停在灵动岛上（或正在拖动进度）时暂停滚动，方便读完当前歌词行。
        if self.lyric_marquee_active() {
            let paused = self.hover == Some(Hit::Island) || self.dragging_progress;
            if !paused {
                let (_, scroll_time) = self.lyric_marquee_params(!self.expanded);
                let cycle = 2.0 * (TITLE_MARQUEE_PAUSE + scroll_time);
                self.lyric_scroll_phase = (self.lyric_scroll_phase + dt).rem_euclid(cycle);
                active = true;
            }
        } else {
            self.lyric_scroll_phase = 0.0;
        }

        // 封面主/辅色平滑过渡到目标色。
        if let Some(target) = self.accent_target {
            let mut current = self.accent_current.unwrap_or(crate::theme::brand_accent());
            let factor = 1.0 - (-dt * 5.5).exp();
            let mut changing = false;
            for (pair, target_pair) in current.iter_mut().zip(target) {
                for (slot, target_value) in pair.iter_mut().zip(target_pair) {
                    let delta = target_value - *slot;
                    if delta.abs() > 0.002 {
                        *slot += delta * factor;
                        changing = true;
                    } else {
                        *slot = target_value;
                    }
                }
            }
            self.accent_current = Some(current);
            if changing {
                active = true;
            }
        }

        let hover = self.hover;
        let pressed = self.pressed;
        let hover_target = if hover.is_some() && pressed != Some(Hit::Island) {
            1.0
        } else if pressed == Some(Hit::Island) {
            0.62
        } else {
            0.0
        };
        let press_target = if pressed == Some(Hit::Island) {
            1.0
        } else {
            0.0
        };
        active |= self.hover_spring.step_toward(hover_target, dt, 380.0, 34.0);
        active |= self.press_spring.step_toward(press_target, dt, 700.0, 34.0);

        let media_target = if self.media.active { 1.0 } else { 0.0 };
        active |= self
            .media_presence
            .step_toward(media_target, dt, 340.0, 32.0);
        active |= drive_button(
            &mut self.hover_prev,
            &mut self.press_prev,
            hover == Some(Hit::MediaPrev),
            pressed == Some(Hit::MediaPrev),
            dt,
        );
        active |= drive_button(
            &mut self.hover_play,
            &mut self.press_play,
            hover == Some(Hit::MediaPlayPause),
            pressed == Some(Hit::MediaPlayPause),
            dt,
        );
        active |= drive_button(
            &mut self.hover_next,
            &mut self.press_next,
            hover == Some(Hit::MediaNext),
            pressed == Some(Hit::MediaNext),
            dt,
        );
        let progress_hovered =
            self.media.can_seek && (self.dragging_progress || hover == Some(Hit::MediaProgress));
        active |= self.hover_progress.step_toward(
            if progress_hovered { 1.0 } else { 0.0 },
            dt,
            460.0,
            38.0,
        );
        if self.title_marquee_active() {
            let max_offset = self.title_width - TITLE_VIEW_WIDTH + TITLE_END_GAP;
            let scroll_time = (max_offset / TITLE_MARQUEE_SPEED).max(0.6);
            let cycle = 2.0 * (TITLE_MARQUEE_PAUSE + scroll_time);
            self.title_scroll_phase = (self.title_scroll_phase + dt).rem_euclid(cycle);
            self.title_scroll_offset =
                title_marquee_offset(self.title_scroll_phase, max_offset, scroll_time);
            active = true;
        } else {
            self.title_scroll_phase = 0.0;
            self.title_scroll_offset = 0.0;
        }
        active
    }

    /// 展开进度只看展开弹簧，不能用总宽度反推：灵动岛内歌词会让收起态胶囊
    /// 也变宽到接近 384，若按宽度计算会被误判为展开态而把收起内容淡出。
    fn expansion_width_progress(&self) -> f32 {
        self.expand_w.value.clamp(0.0, 1.0)
    }

    fn visual_size(&self) -> (f32, f32) {
        let (base_w, base_h) = self.window_size();
        let width_progress = self.expansion_width_progress();
        let avoid = self.avoid.value.clamp(0.0, 1.0);
        let press = self.press_spring.value.clamp(0.0, 1.0);
        let peek = self.hover_spring.value.clamp(0.0, 1.0)
            * (1.0 - width_progress)
            * (1.0 - press)
            * (1.0 - avoid);
        (
            (base_w + 7.0 * peek - 5.0 * press).max(COLLAPSED_W - 5.5),
            (base_h + 1.6 * peek - 2.2 * press).max(COLLAPSED_H - 2.5),
        )
    }

    pub fn draw(&self, g: &Gfx) {
        let appear_value = self.appear.value.clamp(0.0, 1.2);
        let appear_alpha = smoothstep(0.0, 0.55, appear_value).min(1.0);
        if appear_alpha <= 0.001 {
            return;
        }

        let (_, base_h) = self.window_size();
        let (visual_w, visual_h) = self.visual_size();
        let width_progress = self.expansion_width_progress();
        let height_progress = ((base_h - COLLAPSED_H) / (EXPANDED_H - COLLAPSED_H)).clamp(0.0, 1.0);
        let radius_progress = smoothstep(0.0, 1.0, self.expand_h.value.clamp(0.0, 1.0));
        let radius = (COLLAPSED_H * 0.5 + (EXPANDED_RADIUS - COLLAPSED_H * 0.5) * radius_progress)
            .min(visual_h * 0.5)
            .max(0.0);

        // 顶部贴屏，不可见时从屏幕顶边后方滑入并带轻微回弹；自动避让时继续向上收缩。
        let avoid = self.avoid.value.clamp(0.0, 1.0);
        let avoid_shift = avoid * (COLLAPSED_H - AVOID_SLIVER_H);
        let ox = (CANVAS_W - visual_w) * 0.5;
        let oy = -(1.0 - appear_value) * (visual_h + 30.0) - avoid_shift;

        g.set_transform(1.0, 1.0, ox, oy);
        self.draw_shadow(
            g,
            visual_w,
            visual_h,
            radius,
            appear_alpha * (1.0 - 0.72 * avoid),
        );
        self.draw_body(g, visual_w, visual_h, radius, appear_alpha);
        g.push_clip(Rect::new(0.0, 0.0, visual_w, visual_h));

        let cx = visual_w * 0.5;
        let cy = visual_h * 0.5;
        let collapsed_alpha = (1.0 - smoothstep(0.0, 0.45, width_progress)) * appear_alpha;
        let expanded_progress =
            smoothstep(0.30, 0.95, width_progress) * smoothstep(0.20, 0.92, height_progress);
        let expanded_alpha = expanded_progress * appear_alpha;
        let media_p = self.media_presence.value.clamp(0.0, 1.0);

        if collapsed_alpha > 0.002 {
            let press = self.press_spring.value.clamp(0.0, 1.0);
            let scale = 1.0 - 0.10 * width_progress - 0.05 * press;
            g.set_transform(
                scale,
                scale,
                ox + cx * (1.0 - scale),
                oy + cy * (1.0 - scale),
            );
            if media_p < 0.999 {
                self.draw_collapsed_clock(g, cx, cy, collapsed_alpha * (1.0 - media_p));
            }
            if media_p > 0.001 {
                self.draw_collapsed_media(g, cx, cy, collapsed_alpha * media_p);
            }
            g.reset_transform();
        }
        if expanded_alpha > 0.002 {
            let eased = ease_out_cubic(expanded_progress);
            let scale = 0.92 + 0.08 * eased;
            g.set_transform(
                scale,
                scale,
                ox + cx * (1.0 - scale),
                oy + cy * (1.0 - scale),
            );
            if media_p < 0.999 {
                self.draw_expanded_clock(
                    g,
                    visual_w,
                    visual_h,
                    expanded_alpha * (1.0 - media_p),
                    eased,
                );
            }
            if media_p > 0.001 {
                self.draw_expanded_media(g, visual_w, visual_h, expanded_alpha * media_p, eased);
            }
            g.reset_transform();
        }

        g.pop_clip();
        g.reset_transform();

        // 避让态在贴顶极小边界中央绘制一条主题色短条，提示可继续上移唤出或点击展开。
        if !self.expanded && avoid > 0.02 {
            let reveal = smoothstep(0.12, 0.88, avoid);
            let bar_w = AVOID_HANDLE_W * (0.72 + 0.28 * reveal);
            let bar = Rect::new(CANVAS_W * 0.5 - bar_w * 0.5, 2.1, bar_w, 2.8);
            self.fill_accent_rect(g, bar, bar.h * 0.5, appear_alpha * reveal * 0.92);
        }
    }

    fn draw_shadow(&self, g: &Gfx, width: f32, height: f32, radius: f32, alpha: f32) {
        let p = self.palette();
        g.draw_soft_shadow(
            Rect::new(0.0, 0.0, width, height),
            radius,
            26.0,
            5.0,
            0.34 * p.shadow_scale * alpha,
        );
    }

    fn draw_body(&self, g: &Gfx, width: f32, height: f32, radius: f32, alpha: f32) {
        let p = self.palette();
        // 主体向上延伸超过画布顶边，顶部圆角被自然裁掉，形成贴顶胶囊。
        let body = Rect::new(0.0, -radius - 4.0, width, height + radius + 4.0);
        g.fill_surface_round_rect_tone(body, radius, alpha, p.surface());
        let hover = self.hover_spring.value.clamp(0.0, 1.0);
        let rim_alpha = (0.13 + 0.06 * hover) * alpha;
        g.stroke_round_rect(
            body.inset(0.5, 0.5),
            (radius - 0.5).max(0.0),
            p.overlay(rim_alpha),
            1.0,
        );
        g.stroke_round_rect(
            body.inset(1.4, 1.4),
            (radius - 1.4).max(0.0),
            p.overlay(0.045 * alpha),
            1.0,
        );
    }

    fn draw_collapsed_clock(&self, g: &Gfx, cx: f32, cy: f32, alpha: f32) {
        let hover = self.hover_spring.value.clamp(0.0, 1.0);
        let p = self.palette();

        g.glow(
            cx - 21.0,
            cy,
            25.0,
            16.0,
            GlowKind::Warm,
            0.34 * p.glow_scale * alpha * (0.72 + 0.28 * hover),
        );

        let orb = Rect::new(cx - 29.0, cy - 8.0, 16.0, 16.0);
        g.fill_accent_round_rect(orb, 8.0, alpha);
        draw_icon(
            g,
            Icon::Sparkle,
            Rect::new(orb.x + 3.0, orb.y + 3.0, 10.0, 10.0),
            Color::rgb(0xFFFFFF).with_alpha(alpha),
        );

        let time_color = p.hover_text(p.text_primary, hover).with_alpha(alpha);
        g.text(
            &self.clock.time,
            Font::Subtitle,
            Rect::new(cx - 7.0, cy - 10.0, 52.0, 20.0),
            time_color,
            TextAlign::Left,
            VAlign::Center,
        );
    }

    fn draw_collapsed_media(&self, g: &Gfx, cx: f32, cy: f32, alpha: f32) {
        let hover = self.hover_spring.value.clamp(0.0, 1.0);
        let p = self.palette();
        let show_lyric = self.show_island_lyric();
        let lyric_view_w = self
            .lyric_collapsed_width
            .min(self.island_lyric_max_text_w());
        let spectrum_reserve = self.lyric_spectrum_reserve();
        let tile_x = if show_lyric {
            let content_w = LYRIC_TILE_SIZE + LYRIC_TILE_GAP + lyric_view_w + spectrum_reserve;
            cx - content_w * 0.5
        } else {
            cx - 59.0
        };
        let tile = Rect::new(
            tile_x,
            cy - LYRIC_TILE_SIZE * 0.5,
            LYRIC_TILE_SIZE,
            LYRIC_TILE_SIZE,
        );
        self.media_glow(
            g,
            tile.x + tile.w * 0.5,
            tile.y + tile.h * 0.5,
            18.0,
            13.0,
            0.26 * p.glow_scale * alpha,
            GlowKind::Warm,
        );
        if let Some(artwork) = self.media.artwork.as_ref() {
            g.fill_round_rect(tile, 6.5, p.art_tile_bg.with_alpha(alpha));
            g.draw_image(artwork, tile, alpha);
            g.stroke_round_rect(
                tile.inset(0.5, 0.5),
                6.0,
                p.overlay(0.18).with_alpha(alpha),
                1.0,
            );
        } else if let Some(icon) = self.media.source_icon.as_ref() {
            // 没有专辑封面时展示来源播放器/浏览器图标（Shell 图标位图自带透明边距）。
            g.fill_round_rect(tile, 6.5, p.art_tile_bg.with_alpha(alpha));
            g.draw_image(icon, tile.inset(2.0, 2.0), alpha);
            g.stroke_round_rect(
                tile.inset(0.5, 0.5),
                6.0,
                p.overlay(0.18).with_alpha(alpha),
                1.0,
            );
        } else {
            self.fill_accent_rect(g, tile, 6.5, alpha);
            self.draw_equalizer(
                g,
                Rect::new(tile.x + 4.5, tile.y + 4.5, 11.0, 11.0),
                4,
                alpha,
            );
        }
        if show_lyric {
            let text_color = p.hover_text(p.text_primary, hover);
            let progress = (self.lyric_anim_elapsed / DECRYPT_SECS).clamp(0.0, 1.0) as f32;
            let text_x = tile.x + tile.w + LYRIC_TILE_GAP;
            let text_y = cy - COLLAPSED_LYRIC_LINE_H * 0.5;
            if self.collapsed_lyric_marquee_active() {
                g.push_clip(Rect::new(
                    text_x,
                    text_y,
                    lyric_view_w,
                    COLLAPSED_LYRIC_LINE_H,
                ));
                draw_decrypt_glyphs(
                    g,
                    &self.lyric_collapsed_text,
                    &self.lyric_collapsed_slots,
                    ISLAND_LYRIC_FONT,
                    text_x - self.lyric_scroll_offset(true),
                    text_y,
                    COLLAPSED_LYRIC_LINE_H,
                    text_color,
                    self.lyric_highlight_color(&p),
                    alpha,
                    progress,
                    self.lyric_seed,
                    Some(self.karaoke_state()),
                );
                g.pop_clip();
            } else {
                draw_decrypt_glyphs(
                    g,
                    &self.lyric_collapsed_text,
                    &self.lyric_collapsed_slots,
                    ISLAND_LYRIC_FONT,
                    text_x,
                    text_y,
                    COLLAPSED_LYRIC_LINE_H,
                    text_color,
                    self.lyric_highlight_color(&p),
                    alpha,
                    progress,
                    self.lyric_seed,
                    Some(self.karaoke_state()),
                );
            }
            if self.show_audio_spectrum {
                let spectrum = Rect::new(
                    text_x + lyric_view_w + LYRIC_SPECTRUM_GAP,
                    cy - LYRIC_SPECTRUM_H * 0.5,
                    LYRIC_SPECTRUM_W,
                    LYRIC_SPECTRUM_H,
                );
                self.draw_compact_spectrum(g, spectrum, alpha);
            }
        } else {
            let title_color = p.hover_text(p.text_primary, hover).with_alpha(alpha);
            g.text(
                &self.media_title_compact,
                Font::Emphasis,
                Rect::new(cx - 32.0, cy - 10.0, 90.0, 20.0),
                title_color,
                TextAlign::Left,
                VAlign::Center,
            );
        }
    }

    fn draw_expanded_clock(&self, g: &Gfx, width: f32, height: f32, alpha: f32, eased: f32) {
        let ex = (width - EXPANDED_W) * 0.5;
        let ey = (height - EXPANDED_H) * 0.5;
        let hover = self.hover_spring.value.clamp(0.0, 1.0);
        let p = self.palette();

        g.glow(
            ex + 43.0,
            ey + 47.0,
            34.0,
            26.0,
            GlowKind::Warm,
            (0.20 + 0.06 * hover) * p.glow_scale * alpha * eased,
        );
        g.glow(
            ex + 338.0,
            ey + 48.0,
            44.0,
            36.0,
            GlowKind::Ember,
            0.10 * p.glow_scale * alpha * eased,
        );

        let logo = Rect::new(ex + 24.0, ey + 28.0, 38.0, 38.0);
        g.fill_accent_round_rect(logo, 12.5, alpha);
        draw_icon(
            g,
            Icon::Sparkle,
            Rect::new(logo.x + 9.0, logo.y + 9.0, 20.0, 20.0),
            Color::rgb(0xFFFFFF).with_alpha(alpha),
        );

        g.text(
            &self.clock.time,
            Font::Display,
            Rect::new(ex + 76.0, ey + 16.0, 146.0, 62.0),
            p.text_primary.with_alpha(alpha),
            TextAlign::Left,
            VAlign::Center,
        );

        g.fill_rect(
            Rect::new(ex + 232.0, ey + 26.0, 1.0, 42.0),
            p.overlay(0.10).with_alpha(alpha),
        );
        g.text(
            &self.clock.date,
            Font::SubtitleMedium,
            Rect::new(ex + 252.0, ey + 24.0, 120.0, 21.0),
            p.text_primary.with_alpha(0.94 * alpha),
            TextAlign::Left,
            VAlign::Center,
        );
        g.text(
            &self.clock.weekday,
            Font::Caption,
            Rect::new(ex + 252.0, ey + 46.0, 120.0, 19.0),
            p.text_secondary.with_alpha(alpha),
            TextAlign::Left,
            VAlign::Center,
        );
    }

    fn draw_expanded_media(&self, g: &Gfx, width: f32, height: f32, alpha: f32, eased: f32) {
        let content_w = if self.show_audio_spectrum {
            MEDIA_EXPANDED_W
        } else {
            EXPANDED_W
        };
        let ex = (width - content_w) * 0.5;
        let ey = (height - EXPANDED_H) * 0.5;
        let hover = self.hover_spring.value.clamp(0.0, 1.0);
        let p = self.palette();

        self.media_glow(
            g,
            ex + 49.0,
            ey + 47.0,
            42.0,
            32.0,
            (0.20 + 0.05 * hover) * p.glow_scale * alpha * eased,
            GlowKind::Warm,
        );
        if self.show_audio_spectrum {
            self.media_glow(
                g,
                ex + 428.0,
                ey + 47.0,
                44.0,
                32.0,
                0.11 * p.glow_scale * alpha * eased,
                GlowKind::Ember,
            );
        } else {
            self.media_glow(
                g,
                ex + 336.0,
                ey + 47.0,
                34.0,
                30.0,
                0.09 * p.glow_scale * alpha * eased,
                GlowKind::Ember,
            );
        }

        let tile = Rect::new(ex + 20.0, ey + 18.0, 58.0, 58.0);
        if let Some(artwork) = self.media.artwork.as_ref() {
            g.fill_round_rect(tile, 16.0, p.art_tile_bg.with_alpha(alpha));
            g.draw_image(artwork, tile, alpha);
            g.stroke_round_rect(
                tile.inset(0.5, 0.5),
                15.5,
                p.overlay(0.16).with_alpha(alpha),
                1.0,
            );
        } else if let Some(icon) = self.media.source_icon.as_ref() {
            // 没有专辑封面时展示来源播放器/浏览器图标。
            g.fill_round_rect(tile, 16.0, p.art_tile_bg.with_alpha(alpha));
            g.draw_image(icon, tile.inset(7.0, 7.0), alpha);
            g.stroke_round_rect(
                tile.inset(0.5, 0.5),
                15.5,
                p.overlay(0.16).with_alpha(alpha),
                1.0,
            );
        } else {
            self.fill_accent_rect(g, tile, 16.0, alpha);
            self.draw_equalizer(
                g,
                Rect::new(tile.x + 13.0, tile.y + 15.0, 32.0, 28.0),
                4,
                alpha,
            );
        }

        let text_x = ex + 92.0;
        let title_rect = Rect::new(text_x, ey + 15.0, TITLE_VIEW_WIDTH, 21.0);
        if self.title_width > TITLE_VIEW_WIDTH + 0.5 {
            // 完整标题超出可用宽度：在标题矩形内平滑来回滚动，两端停顿；
            // 展开态由 UiState::step 持续推进滚动相位并保持动画帧。
            g.push_clip(title_rect);
            g.text(
                &self.media_title_full,
                Font::TitleLarge,
                Rect::new(
                    title_rect.x - self.title_scroll_offset,
                    title_rect.y,
                    self.title_width + 4.0,
                    title_rect.h,
                ),
                p.text_primary.with_alpha(alpha),
                TextAlign::Left,
                VAlign::Center,
            );
            g.pop_clip();
        } else {
            g.text(
                &self.media_title_full,
                Font::TitleLarge,
                title_rect,
                p.text_primary.with_alpha(alpha),
                TextAlign::Left,
                VAlign::Center,
            );
        }
        if self.dragging_progress && !self.drag_time_label.is_empty() {
            g.text(
                &self.drag_time_label,
                Font::BodyCompact,
                Rect::new(text_x, ey + 37.0, 160.0, 17.0),
                p.text_primary.with_alpha(0.94 * alpha),
                TextAlign::Left,
                VAlign::Center,
            );
        } else if self.show_island_lyric() && !self.lyric_expanded_text.is_empty() {
            let progress = (self.lyric_anim_elapsed / DECRYPT_SECS).clamp(0.0, 1.0) as f32;
            let text_y = ey + 37.0;
            if self.expanded_lyric_marquee_active() {
                g.push_clip(Rect::new(
                    text_x,
                    text_y,
                    EXPANDED_LYRIC_MAX_TEXT_W,
                    EXPANDED_LYRIC_LINE_H,
                ));
                draw_decrypt_glyphs(
                    g,
                    &self.lyric_expanded_text,
                    &self.lyric_expanded_slots,
                    EXPANDED_LYRIC_FONT,
                    text_x - self.lyric_scroll_offset(false),
                    text_y,
                    EXPANDED_LYRIC_LINE_H,
                    p.text_primary,
                    self.lyric_highlight_color(&p),
                    alpha,
                    progress,
                    self.lyric_seed,
                    Some(self.karaoke_state()),
                );
                g.pop_clip();
            } else {
                draw_decrypt_glyphs(
                    g,
                    &self.lyric_expanded_text,
                    &self.lyric_expanded_slots,
                    EXPANDED_LYRIC_FONT,
                    text_x,
                    text_y,
                    EXPANDED_LYRIC_LINE_H,
                    p.text_primary,
                    self.lyric_highlight_color(&p),
                    alpha,
                    progress,
                    self.lyric_seed,
                    Some(self.karaoke_state()),
                );
            }
        } else {
            g.text(
                &self.media_artist_full,
                Font::BodyCompact,
                Rect::new(text_x, ey + 37.0, 160.0, 17.0),
                p.text_secondary.with_alpha(alpha),
                TextAlign::Left,
                VAlign::Center,
            );
        }

        let progress = self.progress_ratio();
        let progress_hover = self.hover_progress.value.clamp(0.0, 1.0);
        let track = Self::progress_track_rect(ex, ey);
        g.fill_round_rect(
            track,
            track.h * 0.5,
            p.overlay(0.13 + 0.07 * progress_hover).with_alpha(alpha),
        );
        if progress > 0.004 {
            let fill = Rect::new(track.x, track.y, (track.w * progress).max(track.h), track.h);
            self.fill_accent_rect(g, fill, track.h * 0.5, alpha);
        }
        let center_y = track.y + track.h * 0.5;
        let thumb_x = track.x + track.w * progress;
        let thumb_radius = 3.0 + 1.4 * progress_hover;
        if progress_hover > 0.05 {
            let halo_radius = thumb_radius + 2.5 * progress_hover;
            g.fill_round_rect(
                Rect::new(
                    thumb_x - halo_radius,
                    center_y - halo_radius,
                    halo_radius * 2.0,
                    halo_radius * 2.0,
                ),
                halo_radius,
                p.overlay(0.14 * progress_hover).with_alpha(alpha),
            );
        }
        g.fill_round_rect(
            Rect::new(
                thumb_x - thumb_radius,
                center_y - thumb_radius,
                thumb_radius * 2.0,
                thumb_radius * 2.0,
            ),
            thumb_radius,
            p.progress_thumb.with_alpha(0.95 * alpha),
        );

        let (prev, play, next) = Self::media_control_rects(ex, ey);
        self.draw_media_button(
            g,
            prev,
            Icon::Previous,
            self.hover_prev.value,
            self.press_prev.value,
            false,
            self.media.can_prev,
            alpha,
        );
        let play_icon = if self.media.playing {
            Icon::Pause
        } else {
            Icon::Play
        };
        self.draw_media_button(
            g,
            play,
            play_icon,
            self.hover_play.value,
            self.press_play.value,
            true,
            true,
            alpha,
        );
        self.draw_media_button(
            g,
            next,
            Icon::Next,
            self.hover_next.value,
            self.press_next.value,
            false,
            self.media.can_next,
            alpha,
        );

        if self.show_audio_spectrum {
            // 右侧：真实音频频谱（WASAPI 回环 + FFT）。
            g.fill_rect(
                Rect::new(ex + SPECTRUM_DIVIDER_X, ey + 24.0, 1.0, 46.0),
                p.overlay(0.10).with_alpha(alpha),
            );
            self.draw_spectrum(g, ex, ey, alpha);
        }
    }

    fn draw_equalizer(&self, g: &Gfx, rect: Rect, bars: usize, alpha: f32) {
        if !self.show_audio_spectrum {
            // 关闭频谱后使用静态品牌星芒占位，不再绘制任何跳动条。
            let size = (rect.w.min(rect.h) * 0.9).max(8.0);
            draw_icon(
                g,
                Icon::Sparkle,
                Rect::new(
                    rect.x + (rect.w - size) * 0.5,
                    rect.y + (rect.h - size) * 0.5,
                    size,
                    size,
                ),
                Color::rgb(0xFFFFFF).with_alpha(0.92 * alpha),
            );
            return;
        }
        let playing = self.media.playing;
        let bars = bars.max(1);
        let gap = if bars > 1 {
            (rect.w * 0.16).max(1.2)
        } else {
            0.0
        };
        let bar_w = ((rect.w - gap * (bars.saturating_sub(1)) as f32) / bars as f32).max(1.2);
        let group = (SPECTRUM_BANDS / bars).max(1);
        for index in 0..bars {
            let start = (index * group).min(SPECTRUM_BANDS - 1);
            let end = if index + 1 == bars {
                SPECTRUM_BANDS
            } else {
                ((index + 1) * group).min(SPECTRUM_BANDS)
            };
            let level = self.spectrum_display[start..end.max(start + 1)]
                .iter()
                .cloned()
                .fold(0.0f32, f32::max);
            let height = (bar_w + (rect.h - bar_w) * level).clamp(bar_w, rect.h);
            let x = rect.x + index as f32 * (bar_w + gap);
            let y = rect.y + rect.h - height;
            let bar_alpha = (0.34 + 0.62 * level) * if playing { 1.0 } else { 0.72 } * alpha;
            g.fill_round_rect(
                Rect::new(x, y, bar_w, height),
                bar_w * 0.5,
                Color::rgb(0xFFFFFF).with_alpha(bar_alpha),
            );
        }
    }

    /// 绘制收起态歌词胶囊右侧的紧凑真实频谱（8 根圆角柱，按 2 段频段合并）。
    fn draw_compact_spectrum(&self, g: &Gfx, rect: Rect, alpha: f32) {
        let bars = LYRIC_SPECTRUM_BARS;
        let gap = 1.6f32;
        let bar_w = ((rect.w - gap * (bars.saturating_sub(1)) as f32) / bars as f32).max(1.0);
        let group = (SPECTRUM_BANDS / bars).max(1);
        let active = self.media.playing;
        let gradient = self.accent_gradient();
        for index in 0..bars {
            let start = (index * group).min(SPECTRUM_BANDS - 1);
            let end = if index + 1 == bars {
                SPECTRUM_BANDS
            } else {
                ((index + 1) * group).min(SPECTRUM_BANDS)
            };
            let level = self.spectrum_display[start..end.max(start + 1)]
                .iter()
                .cloned()
                .fold(0.0f32, f32::max);
            let height = (bar_w + (rect.h - bar_w) * level).clamp(bar_w, rect.h);
            let x = rect.x + index as f32 * (bar_w + gap);
            let y = rect.bottom() - height;
            let bar_alpha = (0.42 + 0.58 * level) * if active { 1.0 } else { 0.68 } * alpha;
            let bar = Rect::new(x, y, bar_w, height);
            if let Some((start_color, end_color)) = gradient {
                g.fill_gradient_round_rect(bar, bar_w * 0.5, bar_alpha, start_color, end_color);
            } else {
                g.fill_accent_round_rect(bar, bar_w * 0.5, bar_alpha);
            }
        }
    }

    /// 绘制展开媒体态右侧频谱：16 根按真实频段电平跳动的圆角柱 + 峰值点。
    fn draw_spectrum(&self, g: &Gfx, ex: f32, ey: f32, alpha: f32) {
        let rect = Self::spectrum_rect(ex, ey);
        let p = self.palette();
        let active = self.media.playing;
        let bars = SPECTRUM_BANDS;
        let gap = SPECTRUM_BAR_GAP;
        let bar_w = ((rect.w - gap * (bars - 1) as f32) / bars as f32).max(1.2);
        let gradient = self.accent_gradient();
        for index in 0..bars {
            let level = self.spectrum_display[index].clamp(0.0, 1.0);
            let height = (bar_w + (rect.h - bar_w) * level).clamp(bar_w, rect.h);
            let x = rect.x + index as f32 * (bar_w + gap);
            let y = rect.bottom() - height;
            let bar_alpha = (0.34 + 0.62 * level) * if active { 1.0 } else { 0.72 } * alpha;
            let bar = Rect::new(x, y, bar_w, height);
            if let Some((start, end)) = gradient {
                g.fill_gradient_round_rect(bar, bar_w * 0.5, bar_alpha, start, end);
            } else {
                g.fill_accent_round_rect(bar, bar_w * 0.5, bar_alpha);
            }
            let peak = self.spectrum_peaks[index].clamp(level, 1.0);
            if peak > level + 0.025 && peak > 0.04 {
                let peak_height = (bar_w + (rect.h - bar_w) * peak).clamp(bar_w, rect.h);
                let cap_y = (rect.bottom() - peak_height).max(rect.y);
                let cap_h = 2.0f32.min(bar_w);
                g.fill_round_rect(
                    Rect::new(x, cap_y, bar_w, cap_h),
                    cap_h * 0.5,
                    p.text_primary.with_alpha(0.48 * alpha),
                );
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_media_button(
        &self,
        g: &Gfx,
        rect: Rect,
        icon: Icon,
        hover: f32,
        press: f32,
        primary: bool,
        enabled: bool,
        alpha: f32,
    ) {
        let hover = hover.clamp(0.0, 1.0);
        let press = press.clamp(0.0, 1.0);
        let p = self.palette();
        let scale = 1.0 - 0.08 * press;
        let w = rect.w * scale;
        let h = rect.h * scale;
        let r = Rect::new(
            rect.x + (rect.w - w) * 0.5,
            rect.y + (rect.h - h) * 0.5,
            w,
            h,
        );
        let dim = if enabled { 1.0 } else { 0.32 };
        if primary {
            self.fill_accent_rect(g, r, r.w * 0.5, (0.90 + 0.10 * hover) * alpha * dim);
            if hover > 0.01 {
                g.fill_round_rect(r, r.w * 0.5, Color::rgba(0xFFFFFF, 0.12 * hover * alpha));
            }
        } else if hover > 0.01 {
            g.fill_round_rect(r, r.w * 0.5, p.overlay(0.09 * hover * alpha));
        }
        let size = if primary { 17.0 } else { 15.0 };
        let cx = r.x + r.w * 0.5;
        let cy = r.y + r.h * 0.5;
        let icon_color = if primary {
            Color::rgb(0xFFFFFF)
        } else {
            p.icon
        };
        draw_icon(
            g,
            icon,
            Rect::new(cx - size * 0.5, cy - size * 0.5, size, size),
            icon_color.with_alpha(alpha * dim),
        );
    }
}

fn drive_button(
    hover: &mut Spring,
    press: &mut Spring,
    hovered: bool,
    pressed: bool,
    dt: f32,
) -> bool {
    let mut active = false;
    let hover_target = if pressed {
        0.6
    } else if hovered {
        1.0
    } else {
        0.0
    };
    active |= hover.step_toward(hover_target, dt, 460.0, 38.0);
    active |= press.step_toward(if pressed { 1.0 } else { 0.0 }, dt, 700.0, 40.0);
    active
}

fn format_time(ms: u64) -> String {
    let total_seconds = ms / 1000;
    format!("{}:{:02}", total_seconds / 60, total_seconds % 60)
}

/// 仅离屏预览使用的静态示例频谱（模拟一段真实音乐的能量分布），不参与运行时绘制。
fn preview_spectrum() -> [f32; SPECTRUM_BANDS] {
    [
        0.56, 0.82, 0.64, 0.94, 0.72, 0.48, 0.86, 0.68, 0.78, 0.54, 0.62, 0.46, 0.52, 0.40, 0.34,
        0.24,
    ]
}

/// 预览用的合成专辑封面（青紫渐变 + 光球），仅用于离线检查封面绘制/圆角遮罩。
fn preview_artwork() -> ImageData {
    let size = 160u32;
    let mut pixels = vec![0u8; (size * size * 4) as usize];
    for y in 0..size {
        for x in 0..size {
            let fx = x as f32 / size as f32;
            let fy = y as f32 / size as f32;
            let dx = fx - 0.62;
            let dy = fy - 0.34;
            let orb = (-(dx * dx + dy * dy) * 16.0).exp();
            let r = (0.16 + 0.32 * fx + 0.20 * (1.0 - fy) + 0.48 * orb).min(1.0);
            let g = (0.18 + 0.15 * fy + 0.12 * fx + 0.40 * orb).min(1.0);
            let b = (0.44 + 0.28 * (1.0 - fx) + 0.14 * fy + 0.36 * orb).min(1.0);
            let index = ((y * size + x) * 4) as usize;
            pixels[index] = (b * 255.0).round() as u8;
            pixels[index + 1] = (g * 255.0).round() as u8;
            pixels[index + 2] = (r * 255.0).round() as u8;
            pixels[index + 3] = 255;
        }
    }
    super::media::apply_rounded_corner_mask(&mut pixels, size, 16.0 / 58.0);
    ImageData::new(0x7072_6576, size, size, Arc::from(pixels))
}

/// 按显示宽度粗估截断文本：中文字符宽 1 单位，ASCII/空白约 0.56/0.4 单位。
fn truncate_display(text: &str, max_units: f32) -> String {
    let mut units = 0.0f32;
    let mut out = String::new();
    for ch in text.chars() {
        let width = if ch.is_whitespace() {
            0.4
        } else if ch.is_ascii() {
            0.56
        } else {
            1.0
        };
        if units + width > max_units {
            return format!("{}…", out.trim_end());
        }
        units += width;
        out.push(ch);
    }
    out.trim_end().to_string()
}

fn ease_out_cubic(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    1.0 - (1.0 - t).powi(3)
}

fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    if edge1 <= edge0 {
        return if x >= edge1 { 1.0 } else { 0.0 };
    }
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// 长标题平滑来回滚动的偏移函数（`phase` 为周期内秒数）。
fn title_marquee_offset(phase: f32, max_offset: f32, scroll_time: f32) -> f32 {
    let pause = TITLE_MARQUEE_PAUSE;
    let scroll_time = scroll_time.max(0.05);
    let phase = phase.rem_euclid(2.0 * (pause + scroll_time));
    let ease = |t: f32| {
        let t = t.clamp(0.0, 1.0);
        t * t * (3.0 - 2.0 * t)
    };
    if phase < pause {
        0.0
    } else if phase < pause + scroll_time {
        max_offset * ease((phase - pause) / scroll_time)
    } else if phase < 2.0 * pause + scroll_time {
        max_offset
    } else {
        let reversed = (phase - 2.0 * pause - scroll_time) / scroll_time;
        max_offset * (1.0 - ease(reversed))
    }
}

/// 利用真实 DirectWrite 测量把文本裁剪为带省略号的版本，保证不超出 `max_width`。
pub(super) fn fit_text_ellipsis(gfx: &Gfx, text: &str, font: Font, max_width: f32) -> String {
    if gfx.measure_text(text, font, 100_000.0).width <= max_width {
        return text.to_string();
    }
    let chars: Vec<char> = text.chars().collect();
    let mut low = 0usize;
    let mut high = chars.len();
    while low < high {
        let mid = (low + high + 1) / 2;
        let mut candidate: String = chars[..mid].iter().collect();
        candidate.push('…');
        if gfx.measure_text(&candidate, font, 100_000.0).width <= max_width {
            low = mid;
        } else {
            high = mid - 1;
        }
    }
    let mut fitted: String = chars[..low].iter().collect();
    fitted.push('…');
    fitted
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_media() -> MediaSnapshot {
        MediaSnapshot {
            active: true,
            title: "夜曲".to_string(),
            artist: "周杰伦".to_string(),
            album: String::new(),
            playing: true,
            position_ms: 75_000,
            duration_ms: 226_000,
            can_prev: true,
            can_next: true,
            can_seek: true,
            artwork: None,
            lyrics: None,
            accent: None,
            source_icon: None,
            lyric_position_offset_ms: 0,
        }
    }

    #[test]
    fn preview_sizes_match_island_modes() {
        let collapsed = UiState::preview("collapsed");
        let (w, h) = collapsed.window_size();
        assert!((w - COLLAPSED_W).abs() < 0.01);
        assert!((h - COLLAPSED_H).abs() < 0.01);
        let (ox, oy) = collapsed.island_origin();
        assert!((ox - (CANVAS_W - COLLAPSED_W) * 0.5).abs() < 0.01);
        assert_eq!(oy, 0.0);

        let expanded = UiState::preview("expanded");
        let (w, h) = expanded.window_size();
        assert!((w - EXPANDED_W).abs() < 0.01);
        assert!((h - EXPANDED_H).abs() < 0.01);
    }

    #[test]
    fn hide_animation_slides_out_and_cancels_smoothly() {
        let mut ui = UiState::new();
        ui.on_show(false);
        for _ in 0..120 {
            ui.step(1.0 / 60.0);
        }
        assert!(ui.appear.value > 0.99);
        ui.begin_hide();
        assert!(!ui.hide_settled());
        let mut frames = 0;
        while !ui.hide_settled() && frames < 240 {
            ui.step(1.0 / 60.0);
            frames += 1;
            assert!(ui.appear.value <= 1.001);
        }
        assert!(ui.hide_settled(), "隐藏动画应在 4 秒内收敛");
        assert!(frames > 1, "隐藏应该经过多帧滑出而不是瞬间消失");
        ui.finish_hide();
        assert_eq!(ui.appear.value, 0.0);
        assert!(!ui.is_expanded());

        // 隐藏途中重新显示：从当前弹簧位置弹回，而不是重新从顶部滑入。
        ui.on_show(true);
        for _ in 0..120 {
            ui.step(1.0 / 60.0);
        }
        ui.begin_hide();
        for _ in 0..8 {
            ui.step(1.0 / 60.0);
        }
        let mid = ui.appear.value;
        assert!(mid < 1.0 && mid > 0.0);
        ui.cancel_hide();
        for _ in 0..240 {
            ui.step(1.0 / 60.0);
        }
        assert!((ui.appear.value - 1.0).abs() < 0.01);
    }

    #[test]
    fn clicking_island_expands_and_collapses() {
        let mut ui = UiState::new();
        ui.on_show(false);
        assert!(!ui.is_expanded());
        let (w, h) = ui.window_size();
        let (ox, oy) = ui.island_origin();
        let cx = ox + w * 0.5;
        let cy = oy + h * 0.5;
        assert!(ui.mouse_down(cx, cy));
        assert!(ui.mouse_up(cx, cy).is_none());
        assert!(ui.is_expanded());

        for _ in 0..150 {
            ui.step(1.0 / 60.0);
        }
        let (w, h) = ui.window_size();
        assert!((w - EXPANDED_W).abs() < 0.2);
        assert!((h - EXPANDED_H).abs() < 0.2);

        let (ox, oy) = ui.island_origin();
        let cx = ox + w * 0.5;
        let cy = oy + h * 0.5;
        assert!(ui.mouse_down(cx, cy));
        assert!(ui.mouse_up(cx, cy).is_none());
        assert!(!ui.is_expanded());
    }

    #[test]
    fn press_state_squishes_and_hover_peeks() {
        let mut ui = UiState::new();
        ui.on_show(false);
        let (base_w, base_h) = ui.window_size();
        let (ox, oy) = ui.island_origin();
        let cx = ox + base_w * 0.5;
        let cy = oy + base_h * 0.5;
        assert!(ui.pointer_moved(Some((cx, cy))));
        for _ in 0..30 {
            ui.step(1.0 / 60.0);
        }
        let (peek_w, peek_h) = ui.visual_size();
        assert!(peek_w > base_w + 4.0);
        assert!(peek_h > base_h);

        assert!(ui.mouse_down(cx, cy));
        for _ in 0..20 {
            ui.step(1.0 / 60.0);
        }
        let (pressed_w, pressed_h) = ui.visual_size();
        assert!(pressed_w < base_w);
        assert!(pressed_h < base_h);
    }

    #[test]
    fn media_buttons_send_commands_without_collapsing() {
        let mut ui = UiState::new();
        ui.on_show(false);
        ui.expand();
        ui.set_media(sample_media());
        for _ in 0..180 {
            ui.step(1.0 / 60.0);
        }
        assert!(ui.is_expanded());
        let (ox, oy) = ui.island_origin();
        let rect = ui.expanded_rect();
        let (prev, play, next) = UiState::media_control_rects(rect.x, rect.y);

        let click = |ui: &mut UiState, r: Rect| {
            let x = ox + r.x + r.w * 0.5;
            let y = oy + r.y + r.h * 0.5;
            assert!(ui.mouse_down(x, y));
            ui.mouse_up(x, y)
        };
        assert_eq!(click(&mut ui, prev), Some(MediaCommand::Previous));
        assert_eq!(click(&mut ui, play), Some(MediaCommand::Toggle));
        assert_eq!(click(&mut ui, next), Some(MediaCommand::Next));
        assert!(ui.is_expanded());

        // 点击文字区域仍然折叠灵动岛。
        let x = ox + rect.x + 130.0;
        let y = oy + rect.y + 47.0;
        assert!(ui.mouse_down(x, y));
        assert_eq!(ui.mouse_up(x, y), None);
        assert!(!ui.is_expanded());
    }

    #[test]
    fn media_text_is_truncated_by_display_width() {
        assert_eq!(truncate_display("夜曲", 6.8), "夜曲");
        assert_eq!(truncate_display("一二三四五六七八", 4.0), "一二三四…");
        assert!(truncate_display("ABCDEFGHIJKLMNOPQRSTUV", 6.8).ends_with('…'));
    }

    #[test]
    fn playback_progress_advances_locally_while_playing() {
        let mut ui = UiState::new();
        ui.set_media(sample_media());
        assert!((ui.progress_ratio() - 75_000.0 / 226_000.0).abs() < 0.001);
        ui.advance_media_phase(0.08);
        assert!((ui.media_position_ms - 75_080.0).abs() < 0.5);

        let paused = MediaSnapshot {
            playing: false,
            position_ms: 90_000,
            ..sample_media()
        };
        ui.set_media(paused);
        assert!((ui.media_position_ms - 90_000.0).abs() < 0.5);
        ui.advance_media_phase(0.08);
        assert!((ui.media_position_ms - 90_000.0).abs() < 0.5);
    }

    #[test]
    fn progress_can_be_dragged_and_seeks_on_release() {
        let mut ui = UiState::new();
        ui.on_show(false);
        ui.expand();
        ui.set_media(sample_media());
        for _ in 0..180 {
            ui.step(1.0 / 60.0);
        }
        let (ox, oy) = ui.island_origin();
        let rect = ui.expanded_rect();
        let track = UiState::progress_track_rect(rect.x, rect.y);
        let y = oy + track.y + track.h * 0.5;

        let x1 = ox + track.x + track.w * 0.25;
        assert!(ui.mouse_down(x1, y));
        assert!(ui.dragging_progress);
        assert!((ui.progress_ratio() - 0.25).abs() < 0.01);

        let x2 = ox + track.x + track.w * 0.75;
        assert!(ui.pointer_moved(Some((x2, y))));
        assert!((ui.progress_ratio() - 0.75).abs() < 0.01);
        let expected = (ui.media.duration_ms as f32 * 0.75).round() as u64;
        assert_eq!(ui.mouse_up(x2, y), Some(MediaCommand::Seek(expected)));
        assert!(ui.is_expanded());
        assert!(!ui.dragging_progress);
        assert!((ui.media_position_ms - expected as f32).abs() < 1.0);

        // 单击进度条任意位置也应跳转，而不是折叠灵动岛。
        let x3 = ox + track.x + track.w * 0.4;
        assert!(ui.mouse_down(x3, y));
        let expected_click = (ui.media.duration_ms as f32 * 0.4).round() as u64;
        assert_eq!(ui.mouse_up(x3, y), Some(MediaCommand::Seek(expected_click)));
        assert!(ui.is_expanded());
    }

    #[test]
    fn progress_drag_is_disabled_when_player_cannot_seek() {
        let mut ui = UiState::new();
        ui.on_show(false);
        ui.expand();
        ui.set_media(MediaSnapshot {
            can_seek: false,
            position_ms: 30_000,
            ..sample_media()
        });
        for _ in 0..180 {
            ui.step(1.0 / 60.0);
        }
        let (ox, oy) = ui.island_origin();
        let rect = ui.expanded_rect();
        let track = UiState::progress_track_rect(rect.x, rect.y);
        let y = oy + track.y + track.h * 0.5;
        let x = ox + track.x + track.w * 0.5;

        assert!(ui.pointer_moved(Some((x, y))));
        assert!(!ui.wants_hand());
        assert!(ui.mouse_down(x, y));
        assert!(!ui.dragging_progress);
        assert_eq!(ui.mouse_up(x, y), None);
        assert!(ui.is_expanded());
        assert!((ui.progress_ratio() - 30_000.0 / 226_000.0).abs() < 0.001);
    }

    #[test]
    fn long_titles_measure_and_scroll_inside_title_rect() {
        let gfx = Gfx::new_layered(512, 120, 96.0).unwrap();
        let mut ui = UiState::new();
        ui.on_show(false);
        ui.expand();
        let mut media = sample_media();
        media.title = "Whataya Want from Me (Long Title Version)".to_string();
        ui.set_media(media);
        ui.refresh_media_metrics(&gfx);
        assert!(ui.title_width > TITLE_VIEW_WIDTH);
        assert!(ui.media_title_compact.ends_with('…'));
        assert!(
            gfx.measure_text(&ui.media_title_compact, Font::Emphasis, 1000.0)
                .width
                <= 88.5
        );

        // 初始停顿阶段不滚动；持续步进后应处于滚动中且偏移不超过上限。
        assert_eq!(ui.title_scroll_offset, 0.0);
        let mut moved = false;
        for _ in 0..180 {
            assert!(ui.step(1.0 / 60.0));
            if ui.title_scroll_offset > 1.0 {
                moved = true;
            }
        }
        assert!(moved);
        let max_offset = ui.title_width - TITLE_VIEW_WIDTH + TITLE_END_GAP;
        assert!(ui.title_scroll_offset <= max_offset + 0.01);

        // 收起后滚动复位。
        ui.collapse();
        for _ in 0..10 {
            ui.step(1.0 / 60.0);
        }
        assert_eq!(ui.title_scroll_offset, 0.0);
    }

    #[test]
    fn island_lyrics_expand_collapsed_capsule_and_switch_modes() {
        let gfx = Gfx::new_layered(512, 120, 96.0).unwrap();
        let mut ui = UiState::new();
        ui.on_show(false);
        let media = MediaSnapshot {
            lyrics: Some(Arc::new(crate::native::lyrics::mock_lyrics(226_000))),
            ..sample_media()
        };
        ui.set_media(media);
        ui.prepare_preview(&gfx);
        assert!(ui.show_island_lyric());
        assert!(ui.lyric_collapsed_width > 40.0);
        let (width, height) = ui.window_size();
        assert!(width > COLLAPSED_W + 20.0 && width <= EXPANDED_W + 0.01);
        assert!((height - COLLAPSED_H).abs() < 0.01);
        // 收起态因歌词变宽绝不能被误判为展开进度，否则封面/歌词会被淡出成空白胶囊。
        assert_eq!(ui.expansion_width_progress(), 0.0);
        assert!(ui.lyric_anim_elapsed < DECRYPT_SECS);
        // 解密动画在帧循环中推进直至 0.65s。
        for _ in 0..60 {
            ui.step(1.0 / 60.0);
        }
        assert!((ui.lyric_anim_elapsed - DECRYPT_SECS).abs() < 0.02);

        // 切到独立歌词窗口模式：灵动岛内歌词被清空，胶囊收回默认宽度。
        assert!(ui.set_lyrics_display_mode(LyricsDisplayMode::Overlay));
        assert!(!ui.show_island_lyric());
        for _ in 0..120 {
            ui.step(1.0 / 60.0);
        }
        let (width, _) = ui.window_size();
        assert!((width - COLLAPSED_W).abs() < 0.5);

        // 切回灵动岛内歌词：按当前播放位置重新选取当前行并排版。
        assert!(ui.set_lyrics_display_mode(LyricsDisplayMode::Island));
        ui.refresh_media_metrics(&gfx);
        assert!(ui.show_island_lyric());
        assert!(ui.lyric_capsule_width() > COLLAPSED_W);
    }

    #[test]
    fn long_island_lyrics_scroll_within_viewport() {
        let gfx = Gfx::new_layered(512, 120, 96.0).unwrap();
        let mut ui = UiState::new();
        ui.on_show(false);
        let mut lyrics = crate::native::lyrics::mock_lyrics(226_000);
        let long_line = "Was that saying writes and found out the truth behind my eyes";
        for line in &mut lyrics.lines {
            line.text = long_line.to_string();
        }
        ui.set_media(MediaSnapshot {
            lyrics: Some(Arc::new(lyrics)),
            ..sample_media()
        });
        ui.prepare_preview(&gfx);
        assert_eq!(ui.lyric_collapsed_text, long_line);
        assert!(!ui.lyric_collapsed_text.ends_with('…'));
        assert!(ui.collapsed_lyric_marquee_active());
        assert!((ui.lyric_capsule_width() - EXPANDED_W).abs() < 0.01);
        assert_eq!(ui.lyric_scroll_offset(true), 0.0);

        let mut max_seen = 0.0f32;
        for _ in 0..300 {
            assert!(ui.step(1.0 / 60.0));
            max_seen = max_seen.max(ui.lyric_scroll_offset(true));
        }
        let (max_offset, _) = ui.lyric_marquee_params(true);
        assert!(max_offset > 40.0);
        assert!(max_seen > 20.0);
        assert!(max_seen <= max_offset + 0.01);

        // 展开态第二行更窄（160），同样保留完整文本并启用视口内滚动。
        ui.expand();
        for _ in 0..180 {
            ui.step(1.0 / 60.0);
        }
        assert!(ui.expanded_lyric_marquee_active());
        assert_eq!(ui.lyric_expanded_text, long_line);
        assert!(ui.lyric_expanded_width > EXPANDED_LYRIC_MAX_TEXT_W);
    }

    #[test]
    fn preview_timeline_offset_shifts_lyrics_without_changing_progress() {
        let gfx = Gfx::new_layered(512, 120, 96.0).unwrap();
        let mut ui = UiState::new();
        ui.on_show(false);
        let lyrics = Arc::new(crate::native::lyrics::Lyrics {
            total_ms: Some(202_000),
            lines: vec![
                crate::native::lyrics::LyricLine {
                    start_ms: 0,
                    end_ms: 35_000,
                    text: "你比从前快乐".to_string(),
                    words: Vec::new(),
                },
                crate::native::lyrics::LyricLine {
                    start_ms: 98_730,
                    end_ms: 102_960,
                    text: "叫我如何能够说的出口".to_string(),
                    words: Vec::new(),
                },
            ],
        });
        let mut media = sample_media();
        media.title = "你比从前快乐 (Live)".to_string();
        media.position_ms = 10_000;
        media.duration_ms = 60_055;
        media.lyrics = Some(Arc::clone(&lyrics));
        media.lyric_position_offset_ms = 89_564;
        ui.set_media(media);
        ui.prepare_preview(&gfx);
        // 试听片段 00:10 应定位到原曲 01:39.56 的歌词行，进度条仍显示片段进度。
        assert_eq!(ui.lyric_line, "叫我如何能够说的出口");
        assert!((ui.progress_ratio() - 10_000.0 / 60_055.0).abs() < 0.001);

        // 偏移归零（完整歌曲时间轴）时同一进度应显示前奏第一行。
        ui.set_media(MediaSnapshot {
            position_ms: 10_000,
            duration_ms: 202_000,
            lyrics: Some(lyrics),
            lyric_position_offset_ms: 0,
            ..sample_media()
        });
        ui.refresh_media_metrics(&gfx);
        assert_eq!(ui.lyric_line, "你比从前快乐");
    }

    #[test]
    fn lyric_offset_shifts_current_line_and_hover_pauses_marquee() {
        let gfx = Gfx::new_layered(512, 120, 96.0).unwrap();
        let mut ui = UiState::new();
        ui.on_show(false);
        let mut lyrics = crate::native::lyrics::mock_lyrics(226_000);
        let long_line = "Was that saying writes and found out the truth behind my eyes";
        for line in &mut lyrics.lines {
            line.text = long_line.to_string();
        }
        ui.set_media(MediaSnapshot {
            position_ms: 75_000,
            duration_ms: 226_000,
            lyrics: Some(Arc::new(lyrics)),
            ..sample_media()
        });
        ui.prepare_preview(&gfx);
        let initial_start = ui.lyric_line_start;
        assert_eq!(initial_start, 68_000);
        // 正值让歌词提前：75s + 6s = 81s -> 进入下一行（80s）并重置滚动/解密。
        assert!(ui.set_lyric_offset_ms(6_000));
        ui.refresh_media_metrics(&gfx);
        assert_eq!(ui.lyric_line_start, 80_000);
        assert_eq!(ui.lyric_anim_elapsed, 0.0);
        assert_eq!(ui.lyric_scroll_phase, 0.0);

        // 等解密完成并滚动一段后，悬停灵动岛应暂停跑马灯相位。
        for _ in 0..240 {
            ui.step(1.0 / 60.0);
        }
        let phase_before_hover = ui.lyric_scroll_phase;
        assert!(phase_before_hover > 0.0);
        ui.hover = Some(Hit::Island);
        for _ in 0..60 {
            ui.step(1.0 / 60.0);
        }
        assert_eq!(ui.lyric_scroll_phase, phase_before_hover);
        ui.hover = None;
        for _ in 0..30 {
            ui.step(1.0 / 60.0);
        }
        assert!(ui.lyric_scroll_phase > phase_before_hover);
    }

    #[test]
    fn cover_accent_transitions_smoothly_on_track_change() {
        let mut ui = UiState::new();
        ui.on_show(false);
        let mut media = sample_media();
        media.accent = Some(crate::native::accent::CoverAccent {
            primary: [230, 60, 40],
            secondary: [40, 90, 230],
        });
        ui.set_media(media);
        let target = [
            [230.0 / 255.0, 60.0 / 255.0, 40.0 / 255.0],
            [40.0 / 255.0, 90.0 / 255.0, 230.0 / 255.0],
        ];
        assert_eq!(ui.accent_target, Some(target));
        let start = ui.accent_current.expect("首次封面主色应从品牌色过渡");
        assert_ne!(start, target);
        ui.step(1.0 / 60.0);
        let after = ui.accent_current.unwrap();
        assert!(after[0][0] > start[0][0]);
        assert!(after[0][2] < start[0][2]);
        assert!(after[1][2] > start[1][2]);
        for _ in 0..180 {
            ui.step(1.0 / 60.0);
        }
        let settled = ui.accent_current.unwrap();
        for (pair, expected_pair) in settled.iter().zip(target) {
            for (actual, expected) in pair.iter().zip(expected_pair) {
                assert!((actual - expected).abs() < 0.005);
            }
        }
        assert!(ui.accent_color().is_some());
        assert!(ui.accent_gradient().is_some());
        let palette = ui.palette();
        let highlight = ui.lyric_highlight_color(&palette);
        assert!(
            (highlight.r - palette.lyric.r).abs() > 0.01
                || (highlight.b - palette.lyric.b).abs() > 0.01
        );
    }

    #[test]
    fn media_expanded_widens_for_right_side_spectrum_without_overlap() {
        let mut ui = UiState::preview("media-expanded");
        let (width, height) = ui.window_size();
        assert!((width - MEDIA_EXPANDED_W).abs() < 0.01);
        assert!((height - EXPANDED_H).abs() < 0.01);
        // 时钟展开态保持原宽度，不因频谱预留空间而变宽。
        let clock = UiState::preview("expanded");
        assert!((clock.window_size().0 - EXPANDED_W).abs() < 0.01);

        let rect = ui.expanded_rect();
        let (prev, play, next) = UiState::media_control_rects(rect.x, rect.y);
        let spectrum = UiState::spectrum_rect(rect.x, rect.y);
        let track = UiState::progress_track_rect(rect.x, rect.y);
        assert!(prev.x < play.x && play.x < next.x);
        assert!(next.right() < spectrum.x, "频谱应位于控制按钮右侧");
        assert!(spectrum.right() <= rect.right(), "频谱不应超出胶囊右边界");
        assert!(spectrum.y >= rect.y && spectrum.bottom() <= rect.bottom());
        assert!(track.right() < spectrum.x);

        // 预览态带入示例频谱；柱高与峰值点应可见，且卡片宽度由媒体出现驱动。
        assert!(ui.spectrum_display.iter().cloned().fold(0.0f32, f32::max) > 0.8);
        assert!(ui.spectrum_peaks.iter().all(|&peak| peak > 0.2));
        ui.collapse();
        for _ in 0..240 {
            ui.step(1.0 / 60.0);
        }
        assert!((ui.window_size().0 - COLLAPSED_W).abs() < 0.2);
    }

    #[test]
    fn real_audio_spectrum_drives_display_peaks_and_settles_on_pause() {
        let mut ui = UiState::new();
        ui.on_show(false);
        ui.set_media(sample_media());
        let mut bands = [0.0f32; SPECTRUM_BANDS];
        bands[2] = 0.9;
        bands[9] = 0.45;
        ui.set_audio_spectrum(bands);
        ui.advance_media_phase(0.033);
        // 快起：首帧即跟随真实频谱目标；无输入频段保持静止。
        assert!(ui.spectrum_display[2] > 0.55);
        assert!((ui.spectrum_display[9] - 0.45 * 0.72).abs() < 0.15);
        assert_eq!(ui.spectrum_display[0], 0.0);
        assert!(ui.spectrum_peaks[2] >= ui.spectrum_display[2]);
        assert!(ui.media_needs_animation());

        // 持续输入：峰值随更高电平抬升。
        bands[2] = 1.0;
        ui.set_audio_spectrum(bands);
        for _ in 0..10 {
            ui.advance_media_phase(0.033);
        }
        assert!(ui.spectrum_display[2] > 0.95);
        assert!(ui.spectrum_peaks[2] > 0.95);

        // 暂停后目标归零：柱高与峰值回落，能量清零后动画停止。
        ui.set_media(MediaSnapshot {
            playing: false,
            ..sample_media()
        });
        ui.set_audio_spectrum([0.0; SPECTRUM_BANDS]);
        for _ in 0..120 {
            ui.advance_media_phase(0.033);
        }
        assert!(ui.spectrum_display.iter().all(|&value| value < 0.006));
        assert!(ui.spectrum_peaks.iter().all(|&value| value < 0.012));
        assert!(!ui.media_needs_animation());
    }

    #[test]
    fn lyric_capsule_shows_spectrum_and_setting_restores_original_layout() {
        let gfx = Gfx::new_layered(512, 120, 96.0).unwrap();
        let mut ui = UiState::new();
        ui.on_show(false);
        ui.set_media(MediaSnapshot {
            lyrics: Some(Arc::new(crate::native::lyrics::mock_lyrics(226_000))),
            ..sample_media()
        });
        ui.prepare_preview(&gfx);
        assert!(ui.show_audio_spectrum());

        // 开启频谱：歌词胶囊在最右侧预留紧凑频谱区，文本视口相应缩短。
        let reserve = LYRIC_SPECTRUM_GAP + LYRIC_SPECTRUM_W;
        let max_text_with_spectrum = ui.island_lyric_max_text_w();
        assert!((ISLAND_LYRIC_MAX_TEXT_W - reserve - max_text_with_spectrum).abs() < 0.01);
        let width_with_spectrum = ui.lyric_capsule_width();
        let spectrum = Rect::new(
            LYRIC_SIDE_PADDING
                + LYRIC_TILE_SIZE
                + LYRIC_TILE_GAP
                + ui.lyric_collapsed_width.min(max_text_with_spectrum)
                + LYRIC_SPECTRUM_GAP,
            0.0,
            LYRIC_SPECTRUM_W,
            LYRIC_SPECTRUM_H,
        );
        assert!(spectrum.x >= LYRIC_SIDE_PADDING + LYRIC_TILE_SIZE + LYRIC_TILE_GAP);
        assert!(
            spectrum.right() + LYRIC_SIDE_PADDING <= width_with_spectrum + 0.01,
            "紧凑频谱应完整落在歌词胶囊内"
        );

        // 频谱数据驱动歌词胶囊的跳动显示；关闭后清空并恢复原有的文本可视宽度。
        ui.set_audio_spectrum([0.9; SPECTRUM_BANDS]);
        ui.advance_media_phase(0.033);
        assert!(ui.spectrum_display[0] > 0.5);
        assert!(ui.set_show_audio_spectrum(false));
        assert!(!ui.show_audio_spectrum());
        assert!(ui.spectrum_display.iter().all(|&value| value == 0.0));
        assert!((ui.island_lyric_max_text_w() - ISLAND_LYRIC_MAX_TEXT_W).abs() < 0.01);
        let width_without_spectrum = ui.lyric_capsule_width();
        assert!(width_without_spectrum < width_with_spectrum);
        assert!(
            (width_with_spectrum - width_without_spectrum - reserve).abs() < 0.01
                || width_with_spectrum >= EXPANDED_W
        );
        for _ in 0..120 {
            ui.step(1.0 / 60.0);
        }
        assert!((ui.window_size().0 - width_without_spectrum).abs() < 0.5);

        // 再次开启恢复频谱预留与原始文本视口。
        assert!(ui.set_show_audio_spectrum(true));
        assert!((ui.island_lyric_max_text_w() - max_text_with_spectrum).abs() < 0.01);
    }

    #[test]
    fn disabling_audio_spectrum_restores_expanded_media_width() {
        let mut ui = UiState::preview("media-expanded");
        assert!((ui.window_size().0 - MEDIA_EXPANDED_W).abs() < 0.01);
        assert!(ui.set_show_audio_spectrum(false));
        let (width, height) = ui.window_size();
        assert!((width - EXPANDED_W).abs() < 0.01);
        assert!((height - EXPANDED_H).abs() < 0.01);
        let rect = ui.expanded_rect();
        assert!((rect.w - EXPANDED_W).abs() < 0.01);
        let (_, _, next) = UiState::media_control_rects(rect.x, rect.y);
        assert!(
            next.right() <= rect.right(),
            "关闭频谱后控制按钮仍应完整落在胶囊内"
        );
        assert!(ui.spectrum_display.iter().all(|&value| value == 0.0));

        // 时钟展开态不受频谱开关影响。
        let mut clock = UiState::preview("expanded");
        clock.set_show_audio_spectrum(false);
        assert!((clock.window_size().0 - EXPANDED_W).abs() < 0.01);
    }

    #[test]
    fn auto_avoid_retracts_to_tiny_boundary_and_click_expands() {
        let mut ui = UiState::new();
        ui.on_show(false);
        let (width, height) = ui.window_size();
        assert!((width - COLLAPSED_W).abs() < 0.01);
        assert!((height - COLLAPSED_H).abs() < 0.01);
        ui.set_avoided(true);
        for _ in 0..120 {
            ui.step(1.0 / 60.0);
        }
        assert!(ui.is_avoiding());
        assert!((ui.avoid_shift() - (COLLAPSED_H - AVOID_SLIVER_H)).abs() < 0.05);
        // 窗口逻辑尺寸保持不变，只缩小可见/可命中区域为贴顶极小边界。
        assert!((ui.window_size().1 - COLLAPSED_H).abs() < 0.01);
        let (ox, _) = ui.island_origin();
        assert!(ui.contains_point(ox + width * 0.5, AVOID_SLIVER_H - 1.0));
        assert!(!ui.contains_point(ox + width * 0.5, AVOID_SLIVER_H + 2.0));
        assert!(!ui.contains_point(ox + width * 0.5, 20.0));

        // 点击贴顶极小边界直接展开灵动岛，并退出避让态。
        let click_x = ox + width * 0.5;
        let click_y = AVOID_SLIVER_H * 0.5;
        assert!(ui.contains_point(click_x, click_y));
        assert!(ui.mouse_down(click_x, click_y));
        assert!(ui.mouse_up(click_x, click_y).is_none());
        assert!(ui.is_expanded());
        assert!(!ui.is_avoiding());
        for _ in 0..120 {
            ui.step(1.0 / 60.0);
        }
        assert!(ui.avoid_shift() < 0.05);
        let (expanded_w, expanded_h) = ui.window_size();
        assert!((expanded_w - EXPANDED_W).abs() < 0.2);
        assert!((expanded_h - EXPANDED_H).abs() < 0.2);
    }
}
