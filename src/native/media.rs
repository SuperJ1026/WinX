//! Windows 系统媒体会话（SMTC）轮询与播放控制。
//!
//! 运行在独立工作线程（MTA）中，不阻塞 UI 线程；每 500ms 读取当前最合适的
//! 媒体会话（优先正在播放，其次暂停），把歌曲信息/封面/进度/歌词/可用控制按钮做成
//! 纯数据快照共享给 UI 线程，并通过 `WM_APP_MEDIA` 唤醒一次重绘。UI 上的控制
//! 按钮与进度拖动通过命令通道回传给工作线程执行。
//!
//! 兼容性回退：部分播放器（例如酷狗）的 SMTC 会话不填充时间轴（EndTime 恒为 0、
//! `IsPlaybackPositionEnabled=false`）。此时用本地歌词总时长 + SMTC 播放/暂停状态
//! 维护估算进度，并关闭拖动 seek；歌词则从酷狗本地 `LyricPath` 缓存（KRC/LRC）离线读取。

use std::ffi::c_void;
use std::sync::{mpsc, Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime};

use windows::Graphics::Imaging::{
    BitmapAlphaMode, BitmapDecoder, BitmapInterpolationMode, BitmapPixelFormat, BitmapTransform,
    ColorManagementMode, ExifOrientationMode,
};
use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSession, GlobalSystemMediaTransportControlsSessionManager,
    GlobalSystemMediaTransportControlsSessionMediaProperties,
    GlobalSystemMediaTransportControlsSessionPlaybackStatus,
};
use windows::Storage::Streams::{DataWriter, InMemoryRandomAccessStream};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::System::WinRT::{RoInitialize, RoUninitialize, RO_INIT_MULTITHREADED};
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_APP};
use winx_ui::gfx::ImageData;

use super::accent::{self, CoverAccent};
use super::app_icon;
use super::audio::{AudioVisualizer, SPECTRUM_BANDS};
use super::kugou_position::{KugouPositionMonitor, KugouPositionSample};
use super::lyrics::{self, Lyrics};
use super::netease;
use super::netease_elog::{NeteaseHotkeyAction, NeteasePlayback};
use super::qqmusic;

/// 媒体快照变化或定时刷新时由工作线程投递给窗口线程的消息。
pub const WM_APP_MEDIA: u32 = WM_APP + 4;

const POLL_INTERVAL: Duration = Duration::from_millis(500);
const COMMAND_SETTLE: Duration = Duration::from_millis(120);
/// 专辑封面统一缩放为 160×160（足够 58px 封面在 2.5x DPI 下清晰，内存仅 ~100KB）。
const ARTWORK_SIZE: u32 = 160;
const ARTWORK_RETRY_MIN: Duration = Duration::from_millis(1500);
const ARTWORK_MAX_ATTEMPTS: u8 = 4;
/// 与展开态封面容器 16/58 的圆角比例一致，在 CPU 侧一次性做抗锯齿圆角裁剪，
/// 绘制时无需 D2D 几何遮罩层。
const ARTWORK_CORNER_RATIO: f32 = 16.0 / 58.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaCommand {
    Previous,
    Toggle,
    Next,
    /// 显式播放（独立控制台/调试用；UI 主按钮仍用 [`MediaCommand::Toggle`]）。
    Play,
    /// 显式暂停（独立控制台/调试用）。
    Pause,
    /// 拖动进度条松手后的绝对播放位置（毫秒）。
    Seek(u64),
}

/// 纯数据快照，UI 线程只读取它，不直接接触 WinRT。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MediaSnapshot {
    pub active: bool,
    pub title: String,
    pub artist: String,
    /// 专辑名（SMTC AlbumTitle；用于区分同名不同版本曲目，例如录音室版 / Live 版）。
    pub album: String,
    pub playing: bool,
    pub position_ms: u64,
    pub duration_ms: u64,
    pub can_prev: bool,
    pub can_next: bool,
    /// 当前播放器是否支持通过 SMTC `TryChangePlaybackPositionAsync` 跳转进度。
    pub can_seek: bool,
    /// 最近一次成功解码的专辑封面；`ImageData` 按 id 做缓存比较。
    pub artwork: Option<ImageData>,
    /// 当前曲目的同步歌词（酷狗本地缓存 KRC/LRC 或模拟媒体示例）；无歌词为 `None`。
    pub lyrics: Option<Arc<Lyrics>>,
    /// 从专辑封面提取的主题色（主色 + 辅助色）；无封面或灰度封面为 `None`（界面回退默认品牌色）。
    pub accent: Option<CoverAccent>,
    /// 没有专辑封面时的来源应用图标（播放器/浏览器图标，来自 SMTC SourceAppUserModelId）。
    pub source_icon: Option<ImageData>,
    /// 歌词查找位置相对播放进度的偏移（毫秒）。QQ 音乐 VIP 试听时 SMTC 只报告 60 秒片段内
    /// 相对进度，歌词仍按整曲时间轴高亮，因此查歌词时叠加试听片段在原曲中的起点；
    /// 进度条仍显示片段进度。
    pub lyric_position_offset_ms: u64,
}

enum WorkerCommand {
    Media(MediaCommand),
    SetMock(bool),
    Shutdown,
}

pub struct MediaController {
    shared: Arc<Mutex<MediaSnapshot>>,
    commands: mpsc::Sender<WorkerCommand>,
    thread: Option<JoinHandle<()>>,
    /// WASAPI 回环采集 + FFT 实时频谱（与 SMTC 快照无关，持续捕获系统当前输出）。
    audio: Arc<AudioVisualizer>,
}

impl MediaController {
    pub fn start(hwnd: isize) -> Self {
        let (tx, rx) = mpsc::channel();
        let shared = Arc::new(Mutex::new(MediaSnapshot::default()));
        let shared_worker = Arc::clone(&shared);
        let thread = thread::Builder::new()
            .name("winx-media-smtc".to_string())
            .spawn(move || worker(hwnd, shared_worker, rx))
            .ok();
        Self {
            shared,
            commands: tx,
            thread,
            audio: AudioVisualizer::start(),
        }
    }

    pub fn snapshot(&self) -> MediaSnapshot {
        self.shared
            .lock()
            .map(|guard| guard.clone())
            .unwrap_or_default()
    }

    /// 读取系统当前播放音频的实时频谱（16 段电平，0..=1）。
    pub fn spectrum(&self) -> [f32; SPECTRUM_BANDS] {
        self.audio.snapshot()
    }

    /// 与独立歌词胶囊共享的频谱分析句柄。
    pub fn audio_handle(&self) -> Arc<AudioVisualizer> {
        Arc::clone(&self.audio)
    }

    /// 开启/暂停 WASAPI 回环采集（灵动岛隐藏、暂停或关闭频谱时暂停以节省资源）。
    pub fn set_audio_capture_active(&self, active: bool) {
        self.audio.set_active(active);
    }

    pub fn send(&self, command: MediaCommand) {
        let _ = self.commands.send(WorkerCommand::Media(command));
    }

    /// 切换媒体源：`true` 使用内置模拟曲目（不依赖系统媒体会话），`false` 回到 SMTC。
    pub fn set_mock(&self, enabled: bool) {
        let _ = self.commands.send(WorkerCommand::SetMock(enabled));
    }
}

impl Drop for MediaController {
    fn drop(&mut self) {
        let _ = self.commands.send(WorkerCommand::Shutdown);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[derive(Default)]
struct ArtworkCache {
    track_key: String,
    artwork: Option<ImageData>,
    accent: Option<CoverAccent>,
    attempts: u8,
    last_attempt: Option<Instant>,
    next_id: u64,
}

impl ArtworkCache {
    fn resolve(
        &mut self,
        properties: &GlobalSystemMediaTransportControlsSessionMediaProperties,
        track_key: &str,
    ) -> (Option<ImageData>, Option<CoverAccent>) {
        if self.track_key != track_key {
            self.track_key.clear();
            self.track_key.push_str(track_key);
            self.artwork = None;
            self.accent = None;
            self.attempts = 0;
            self.last_attempt = None;
        }
        if self.artwork.is_some() || self.attempts >= ARTWORK_MAX_ATTEMPTS {
            return (self.artwork.clone(), self.accent);
        }
        let now = Instant::now();
        if self
            .last_attempt
            .is_some_and(|last| now.duration_since(last) < ARTWORK_RETRY_MIN)
        {
            return (self.artwork.clone(), self.accent);
        }
        self.last_attempt = Some(now);
        self.attempts += 1;
        self.next_id = self.next_id.wrapping_add(1).max(1);
        match load_artwork(properties, self.next_id) {
            Some(artwork) => {
                self.accent = accent::extract_image_accent(&artwork);
                self.artwork = Some(artwork.clone());
                (Some(artwork), self.accent)
            }
            None => (None, None),
        }
    }
}

#[derive(Default)]
struct AppIconCache {
    key: String,
    icon: Option<ImageData>,
    accent: Option<CoverAccent>,
    next_id: u64,
}

impl AppIconCache {
    fn resolve(&mut self, aumid: Option<&str>) -> (Option<ImageData>, Option<CoverAccent>) {
        let key = aumid.unwrap_or("").trim();
        if self.key != key {
            self.key.clear();
            self.key.push_str(key);
            self.next_id = self.next_id.wrapping_add(1).max(1);
            self.icon = if key.is_empty() {
                None
            } else {
                app_icon::load_app_icon(key, 0x4943_4F4E_0000_0000 | self.next_id)
            };
            self.accent = self.icon.as_ref().and_then(accent::extract_image_accent);
        }
        (self.icon.clone(), self.accent)
    }
}

struct FallbackClock {
    position_ms: f64,
    last_tick: Instant,
    playing: bool,
    /// 是否是 WinX 首次观察到的曲目（启动时歌曲已在播放，可尝试用歌词文件 mtime 定位）。
    allow_mtime_anchor: bool,
    mtime_anchor_applied: bool,
}

/// 会话快照的补充信息：本地歌词、SMTC 时间轴缺失时的估算进度。
struct MediaExtras {
    track_key: String,
    lyrics: Option<Arc<Lyrics>>,
    lyrics_modified: Option<SystemTime>,
    lyrics_attempts: u8,
    lyrics_last_attempt: Option<Instant>,
    netease: netease::NeteaseLyricsService,
    netease_artwork: Option<ImageData>,
    netease_accent: Option<CoverAccent>,
    next_netease_art_id: u64,
    qqmusic: qqmusic::QqLyricsService,
    fallback: Option<FallbackClock>,
}

impl MediaExtras {
    fn new() -> Self {
        Self {
            track_key: String::new(),
            lyrics: None,
            lyrics_modified: None,
            lyrics_attempts: 0,
            lyrics_last_attempt: None,
            netease: netease::NeteaseLyricsService::new(),
            netease_artwork: None,
            netease_accent: None,
            next_netease_art_id: 0x4E43_4D00_0000_0000,
            qqmusic: qqmusic::QqLyricsService::new(),
            fallback: None,
        }
    }

    fn reset(&mut self) {
        self.track_key.clear();
        self.lyrics = None;
        self.lyrics_modified = None;
        self.lyrics_attempts = 0;
        self.lyrics_last_attempt = None;
        self.netease.reset();
        self.netease_artwork = None;
        self.netease_accent = None;
        self.qqmusic.reset();
        self.fallback = None;
    }

    fn poll_netease_playback(&mut self) -> Option<NeteasePlayback> {
        self.netease.poll_playback()
    }

    fn send_netease_hotkey(&self, action: NeteaseHotkeyAction) -> bool {
        self.netease.send_hotkey(action)
    }

    #[cfg_attr(not(test), allow(dead_code))]
    fn apply(&mut self, snapshot: &mut MediaSnapshot, has_timeline: bool, now: Instant) {
        self.apply_source(snapshot, has_timeline, now, false, false);
    }

    fn apply_source(
        &mut self,
        snapshot: &mut MediaSnapshot,
        has_timeline: bool,
        now: Instant,
        is_netease: bool,
        is_qqmusic: bool,
    ) {
        if !snapshot.active {
            self.reset();
            *snapshot = MediaSnapshot::default();
            return;
        }
        let key = format!(
            "{}\0{}\0{}",
            snapshot.title, snapshot.artist, snapshot.album
        );
        let first_observation = key != self.track_key && self.track_key.is_empty();
        if key != self.track_key {
            self.track_key = key.clone();
            self.lyrics = None;
            self.lyrics_modified = None;
            self.lyrics_attempts = 0;
            self.lyrics_last_attempt = None;
            self.netease.reset_track();
            self.netease_artwork = None;
            self.netease_accent = None;
            self.qqmusic.reset_track();
            self.fallback = None;
        }
        if !is_netease && !is_qqmusic {
            // 酷狗本地缓存目录可能较大；网易云/QQ 音乐曲目分别交给对应适配器获取歌词。
            self.ensure_lyrics(now, &snapshot.title, &snapshot.artist);
        }
        let mut netease_playback = None;
        if is_netease {
            let want_lyrics = self.lyrics.is_none();
            let sync = self
                .netease
                .sync(&snapshot.title, &snapshot.artist, &key, want_lyrics);
            if let Some(bytes) = sync.cover.as_deref() {
                if self.netease_artwork.is_none() {
                    self.next_netease_art_id = self.next_netease_art_id.wrapping_add(1).max(1);
                    if let Some(image) = decode_artwork_bytes(bytes, self.next_netease_art_id) {
                        self.netease_accent = accent::extract_image_accent(&image);
                        self.netease_artwork = Some(image);
                    }
                }
            }
            if snapshot.duration_ms == 0 {
                if let Some(duration) = sync
                    .playback
                    .as_ref()
                    .map(|playback| playback.duration_ms)
                    .filter(|duration| *duration > 0)
                    .or(sync.duration_ms)
                {
                    snapshot.duration_ms = duration;
                }
            }
            if let Some(fetched) = sync.lyrics {
                self.lyrics = Some(fetched);
            }
            if snapshot.artwork.is_none() {
                if let Some(artwork) = &self.netease_artwork {
                    snapshot.artwork = Some(artwork.clone());
                    snapshot.accent = self.netease_accent.or(snapshot.accent);
                }
            }
            netease_playback = sync.playback;
        }
        if is_qqmusic {
            let want_lyrics = self.lyrics.is_none();
            let sync = self.qqmusic.sync(
                &snapshot.title,
                &snapshot.artist,
                &snapshot.album,
                snapshot.duration_ms,
                &key,
                want_lyrics,
            );
            if let Some(fetched) = sync.lyrics {
                self.lyrics = Some(fetched);
            }
            snapshot.lyric_position_offset_ms = sync
                .preview
                .map(|preview| preview.lyric_offset_for_timeline(snapshot.duration_ms))
                .unwrap_or(0);
        } else {
            snapshot.lyric_position_offset_ms = 0;
        }
        snapshot.lyrics = self.lyrics.clone();

        if has_timeline {
            // 播放器正确填充了 SMTC 时间轴：直接使用精确进度与 seek 能力。
            self.fallback = None;
            return;
        }

        if snapshot.duration_ms == 0 {
            if let Some(duration) = self.lyrics.as_ref().and_then(|lyrics| lyrics.duration_ms()) {
                snapshot.duration_ms = duration;
            }
        }
        if let Some(playback) = netease_playback {
            if snapshot.duration_ms == 0 && playback.duration_ms > 0 {
                snapshot.duration_ms = playback.duration_ms;
            }
            let mut position_ms = playback.position_ms;
            if snapshot.duration_ms > 0 {
                position_ms = position_ms.min(snapshot.duration_ms);
            }
            snapshot.position_ms = position_ms;
            snapshot.can_seek = false;
            let playing = snapshot.playing;
            let clock = self.fallback.get_or_insert_with(|| FallbackClock {
                position_ms: position_ms as f64,
                last_tick: now,
                playing,
                allow_mtime_anchor: false,
                mtime_anchor_applied: true,
            });
            clock.position_ms = position_ms as f64;
            clock.last_tick = now;
            clock.playing = playing;
            clock.allow_mtime_anchor = false;
            clock.mtime_anchor_applied = true;
            return;
        }
        let playing = snapshot.playing;
        let duration_ms = snapshot.duration_ms;
        let clock = self.fallback.get_or_insert_with(|| FallbackClock {
            position_ms: 0.0,
            last_tick: now,
            playing,
            allow_mtime_anchor: first_observation,
            mtime_anchor_applied: false,
        });
        // 酷狗会在歌曲开始播放时更新歌词缓存文件；WinX 启动时歌曲已在播放（首次观察），
        // 用文件 mtime 推算已播放时长可避免进度从 0 开始。若是运行中观察到的切歌，
        // 直接以当前时刻为 0 起步，不依赖 mtime（防止命中历史缓存文件的旧时间）。
        let mut anchored = false;
        if clock.allow_mtime_anchor && !clock.mtime_anchor_applied {
            if let Some(modified) = self.lyrics_modified {
                if let Ok(elapsed) = SystemTime::now().duration_since(modified) {
                    let elapsed_ms = elapsed.as_secs_f64() * 1000.0;
                    if duration_ms > 0 {
                        clock.allow_mtime_anchor = false;
                        clock.mtime_anchor_applied = true;
                        if elapsed_ms >= 0.0 && elapsed_ms <= duration_ms as f64 + 15_000.0 {
                            clock.position_ms = elapsed_ms.min(duration_ms as f64);
                            clock.last_tick = now;
                            clock.playing = playing;
                            anchored = true;
                        }
                    }
                }
            }
        }
        if !anchored && clock.playing {
            let elapsed_ms = now.saturating_duration_since(clock.last_tick).as_secs_f64() * 1000.0;
            clock.position_ms += elapsed_ms;
        }
        clock.last_tick = now;
        clock.playing = playing;
        if duration_ms > 0 {
            let duration = duration_ms as f64;
            if clock.position_ms >= duration {
                clock.position_ms %= duration;
            }
            snapshot.position_ms = (clock.position_ms.round() as u64).min(duration_ms);
        } else {
            snapshot.position_ms = clock.position_ms.round() as u64;
        }
        snapshot.can_seek = false;
    }

    fn ensure_lyrics(&mut self, now: Instant, title: &str, artist: &str) {
        const MAX_LYRIC_ATTEMPTS: u8 = 8;
        const LYRIC_RETRY_INTERVAL: Duration = Duration::from_millis(1000);
        if self.lyrics.is_some() || self.lyrics_attempts >= MAX_LYRIC_ATTEMPTS {
            return;
        }
        if self
            .lyrics_last_attempt
            .is_some_and(|last| now.saturating_duration_since(last) < LYRIC_RETRY_INTERVAL)
        {
            return;
        }
        self.lyrics_last_attempt = Some(now);
        self.lyrics_attempts += 1;
        if let Some(loaded) = lyrics::load_local_lyrics(title, artist) {
            self.lyrics = Some(Arc::new(loaded.lyrics));
            self.lyrics_modified = loaded.modified;
        }
    }
}

#[derive(Clone)]
struct KugouAnchor {
    key: String,
    position_ms: u64,
    duration_ms: u64,
    last_tick: Instant,
    playing: bool,
    last_ui_position_ms: u64,
}

/// 对酷狗等 SMTC 无时间轴的会话，用 MSAA 读取其界面时间标签作为精确进度；
/// 短暂读取失败时沿用上次成功值按播放状态外推，避免进度回跳。
fn apply_kugou_ui_position(
    snapshot: &mut MediaSnapshot,
    is_kugou: bool,
    sample: Option<KugouPositionSample>,
    anchor: &mut Option<KugouAnchor>,
    now: Instant,
) -> bool {
    if !snapshot.active || !is_kugou {
        *anchor = None;
        return snapshot.duration_ms > 0;
    }
    if snapshot.duration_ms > 0 {
        return true;
    }
    let key = format!("{}\0{}", snapshot.title, snapshot.artist);
    if let Some(sample) = sample.filter(|sample| {
        now.saturating_duration_since(sample.read_at) <= Duration::from_millis(1800)
    }) {
        let ui_position_ms = sample.position_ms;
        let duration_ms = sample.duration_ms;
        if duration_ms == 0 {
            return false;
        }
        let position_ms = blend_kugou_sample(
            anchor.as_ref(),
            &key,
            ui_position_ms.min(duration_ms),
            duration_ms,
            snapshot.playing,
            now,
        );
        *anchor = Some(KugouAnchor {
            key,
            position_ms,
            duration_ms,
            last_tick: now,
            playing: snapshot.playing,
            last_ui_position_ms: ui_position_ms.min(duration_ms),
        });
        snapshot.position_ms = position_ms;
        snapshot.duration_ms = duration_ms;
        return true;
    }
    let Some(state) = anchor.as_mut() else {
        return false;
    };
    if state.key != key {
        *anchor = None;
        return false;
    }
    if state.playing {
        let elapsed = now.saturating_duration_since(state.last_tick).as_millis() as u64;
        state.position_ms = state
            .position_ms
            .saturating_add(elapsed)
            .min(state.duration_ms);
    }
    state.last_tick = now;
    state.playing = snapshot.playing;
    snapshot.position_ms = state.position_ms;
    snapshot.duration_ms = state.duration_ms;
    true
}

/// 酷狗界面时间标签只有秒级精度；结合上一次锚点与经过时间平滑到亚秒，
/// 避免同一显示秒内进度向回跳，同时仍能及时响应切歌/拖动造成的大幅跳转。
/// 若界面被隐藏/挂起导致标签值长时间不刷新，则继续按本地时钟外推而不是回退。
fn blend_kugou_sample(
    previous: Option<&KugouAnchor>,
    key: &str,
    ui_position_ms: u64,
    duration_ms: u64,
    playing: bool,
    now: Instant,
) -> u64 {
    let Some(state) = previous.filter(|state| state.key == key && state.duration_ms == duration_ms)
    else {
        return ui_position_ms;
    };
    let elapsed = if state.playing {
        now.saturating_duration_since(state.last_tick).as_millis() as u64
    } else {
        0
    };
    let predicted = state.position_ms.saturating_add(elapsed).min(duration_ms);
    let ui_changed = ui_position_ms != state.last_ui_position_ms;
    if !ui_changed {
        return predicted;
    }
    if playing && state.playing {
        if predicted >= ui_position_ms && predicted <= ui_position_ms.saturating_add(1700) {
            predicted
        } else {
            ui_position_ms
        }
    } else {
        ui_position_ms
    }
}

fn worker(hwnd: isize, shared: Arc<Mutex<MediaSnapshot>>, rx: mpsc::Receiver<WorkerCommand>) {
    let ro_initialized = unsafe { RoInitialize(RO_INIT_MULTITHREADED) }.is_ok();

    let mut manager: Option<GlobalSystemMediaTransportControlsSessionManager> = None;
    let mut current_session: Option<GlobalSystemMediaTransportControlsSession> = None;
    let mut artwork = ArtworkCache::default();
    let mut app_icons = AppIconCache::default();
    let mut extras = MediaExtras::new();
    let kugou_monitor = KugouPositionMonitor::start();
    let mut kugou_anchor: Option<KugouAnchor> = None;
    let mut netease_fallback = false;
    let mut mock = MockMedia::new();
    let mut last = MediaSnapshot::default();
    let mut next_poll = Instant::now();

    loop {
        let now = Instant::now();
        let timeout = if now >= next_poll {
            Duration::from_millis(0)
        } else {
            (next_poll - now).min(Duration::from_millis(100))
        };

        match rx.recv_timeout(timeout) {
            Ok(WorkerCommand::Shutdown) => break,
            Ok(WorkerCommand::SetMock(enabled)) => {
                mock.set_enabled(enabled);
                extras.reset();
                kugou_anchor = None;
                netease_fallback = false;
                if !enabled {
                    current_session = None;
                }
                next_poll = Instant::now();
            }
            Ok(WorkerCommand::Media(command)) => {
                if mock.enabled {
                    mock.apply(command, Instant::now());
                    next_poll = Instant::now();
                } else {
                    if let Some(session) = &current_session {
                        apply_command(session, command);
                    } else if netease_fallback {
                        if let Some(action) = netease_hotkey_action(command, last.playing) {
                            let _ = extras.send_netease_hotkey(action);
                        }
                    }
                    next_poll = Instant::now() + COMMAND_SETTLE;
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }

        if Instant::now() < next_poll {
            continue;
        }

        let mut snapshot = if mock.enabled {
            mock.snapshot(Instant::now())
        } else {
            if manager.is_none() {
                manager = GlobalSystemMediaTransportControlsSessionManager::RequestAsync()
                    .ok()
                    .and_then(|operation| operation.join().ok());
            }
            match &manager {
                Some(manager) => {
                    poll_sessions(manager, &mut current_session, &mut artwork, &mut app_icons)
                }
                None => MediaSnapshot::default(),
            }
        };
        if !mock.enabled {
            let poll_now = Instant::now();
            let source_aumid = snapshot.active.then(|| {
                current_session
                    .as_ref()
                    .and_then(|session| session.SourceAppUserModelId().ok())
                    .map(|id| id.to_string_lossy().to_ascii_lowercase())
            });
            let source_aumid = source_aumid.flatten();
            let mut is_kugou = source_aumid
                .as_deref()
                .is_some_and(|id| id.contains("kugou"));
            let mut is_netease = source_aumid
                .as_deref()
                .is_some_and(netease::is_netease_aumid);
            let mut is_qqmusic = source_aumid
                .as_deref()
                .is_some_and(qqmusic::is_qqmusic_aumid);
            let netease_local = extras.poll_netease_playback();
            let netease_local = if netease::is_netease_process_running() {
                netease_local
            } else {
                None
            };
            // 部分设备/版本的 SMTC AUMID 不是约定名称；若本地日志的当前曲目与 SMTC
            // 标题/歌手一致，也归入网易云适配（保留 SMTC 的封面与播放控制）。
            if snapshot.active && !is_netease && !is_kugou && !is_qqmusic {
                if let Some(playback) = netease_local.as_ref() {
                    if netease::playback_matches_track(playback, &snapshot.title, &snapshot.artist)
                    {
                        is_netease = true;
                    }
                }
            }
            // 没有 SMTC 会话，或 SMTC 只有其它应用的暂停会话而网易云正在播放时：
            // 直接用 elog 本地状态合成媒体快照（兼容不注册 SMTC 的 3.x/Windows 10 客户端）。
            let netease_local_playing = netease_local
                .as_ref()
                .is_some_and(|playback| playback.playing);
            let snapshot_priority = is_netease || is_kugou || is_qqmusic;
            let mut used_netease_fallback = false;
            let keep_netease_fallback =
                netease_fallback && netease_local.is_some() && !snapshot.playing;
            let prefer_netease_fallback = if !snapshot.active {
                true
            } else if netease_local_playing {
                // 网易云正在播放时优先于其它媒体；但已有三大音乐平台的播放中 SMTC 会话时保留它。
                !snapshot.playing || !snapshot_priority
            } else {
                keep_netease_fallback
            };
            if prefer_netease_fallback {
                if let Some(playback) = netease_local
                    .as_ref()
                    .filter(|playback| !playback.title.trim().is_empty())
                {
                    let (source_icon, icon_accent) = app_icons.resolve(Some("cloudmusic.exe"));
                    snapshot = MediaSnapshot {
                        active: true,
                        title: playback.title.clone(),
                        artist: playback.artist.clone(),
                        album: String::new(),
                        playing: playback.playing,
                        position_ms: 0,
                        duration_ms: 0,
                        can_prev: true,
                        can_next: true,
                        can_seek: false,
                        artwork: None,
                        lyrics: None,
                        accent: icon_accent,
                        source_icon,
                        lyric_position_offset_ms: 0,
                    };
                    current_session = None;
                    is_kugou = false;
                    is_netease = true;
                    is_qqmusic = false;
                    used_netease_fallback = true;
                }
            }
            netease_fallback = used_netease_fallback;
            let mut has_timeline = snapshot.duration_ms > 0;
            if !has_timeline && snapshot.active {
                has_timeline = apply_kugou_ui_position(
                    &mut snapshot,
                    is_kugou,
                    kugou_monitor.latest(),
                    &mut kugou_anchor,
                    poll_now,
                );
            } else if !snapshot.active || has_timeline {
                kugou_anchor = None;
            }
            extras.apply_source(
                &mut snapshot,
                has_timeline,
                poll_now,
                is_netease,
                is_qqmusic,
            );
        }
        next_poll = Instant::now() + POLL_INTERVAL;

        if snapshot != last {
            last = snapshot.clone();
            if let Ok(mut guard) = shared.lock() {
                *guard = snapshot;
            }
            unsafe {
                let hwnd = HWND(hwnd as *mut c_void);
                let _ = PostMessageW(Some(hwnd), WM_APP_MEDIA, WPARAM(0), LPARAM(0));
            }
        }
    }

    if ro_initialized {
        unsafe {
            RoUninitialize();
        }
    }
}

struct MockTrack {
    title: &'static str,
    artist: &'static str,
    duration_ms: u64,
    artwork_style: Option<u8>,
    has_lyrics: bool,
}

const MOCK_TRACKS: &[MockTrack] = &[
    MockTrack {
        title: "夜曲",
        artist: "周杰伦",
        duration_ms: 226_000,
        artwork_style: Some(0),
        has_lyrics: true,
    },
    MockTrack {
        title: "晴天",
        artist: "周杰伦",
        duration_ms: 269_000,
        artwork_style: None,
        has_lyrics: false,
    },
    MockTrack {
        title: "海阔天空",
        artist: "Beyond",
        duration_ms: 326_000,
        artwork_style: Some(1),
        has_lyrics: true,
    },
];

/// 控制台调试用的模拟媒体源：不依赖系统媒体会话即可驱动完整媒体 UI、进度与歌词。
struct MockMedia {
    enabled: bool,
    track: usize,
    playing: bool,
    position_ms: u64,
    last_tick: Instant,
    artwork: Option<ImageData>,
    lyrics: Option<Arc<Lyrics>>,
    accent: Option<CoverAccent>,
    next_art_id: u64,
}

impl MockMedia {
    fn new() -> Self {
        Self {
            enabled: false,
            track: 0,
            playing: false,
            position_ms: 0,
            last_tick: Instant::now(),
            artwork: None,
            lyrics: None,
            accent: None,
            next_art_id: 0,
        }
    }

    fn current_track(&self) -> &'static MockTrack {
        &MOCK_TRACKS[self.track % MOCK_TRACKS.len()]
    }

    fn set_enabled(&mut self, enabled: bool) {
        if self.enabled == enabled {
            return;
        }
        self.enabled = enabled;
        if enabled {
            self.track = 0;
            self.playing = true;
            self.position_ms = 75_000.min(self.current_track().duration_ms);
            self.last_tick = Instant::now();
            self.refresh_track_assets();
        } else {
            self.playing = false;
            self.position_ms = 0;
            self.artwork = None;
            self.lyrics = None;
            self.accent = None;
        }
    }

    fn refresh_track_assets(&mut self) {
        let track = self.current_track();
        self.artwork = track.artwork_style.map(|style| {
            self.next_art_id = self.next_art_id.wrapping_add(1).max(1);
            make_mock_artwork(style, self.next_art_id)
        });
        self.accent = self.artwork.as_ref().and_then(accent::extract_image_accent);
        self.lyrics = if track.has_lyrics {
            Some(Arc::new(lyrics::mock_lyrics(track.duration_ms)))
        } else {
            None
        };
    }

    fn advance(&mut self, now: Instant) {
        let elapsed = now.saturating_duration_since(self.last_tick);
        self.last_tick = now;
        if !self.playing || elapsed.is_zero() {
            return;
        }
        let mut position = self.position_ms.saturating_add(elapsed.as_millis() as u64);
        let mut track = self.track % MOCK_TRACKS.len();
        let mut wrapped = false;
        for _ in 0..MOCK_TRACKS.len() + 1 {
            let duration = MOCK_TRACKS[track].duration_ms.max(1);
            if position < duration {
                break;
            }
            position -= duration;
            track = (track + 1) % MOCK_TRACKS.len();
            wrapped = true;
        }
        self.track = track;
        self.position_ms = position.min(self.current_track().duration_ms);
        if wrapped {
            self.refresh_track_assets();
        }
    }

    fn apply(&mut self, command: MediaCommand, now: Instant) {
        self.advance(now);
        match command {
            MediaCommand::Toggle => self.playing = !self.playing,
            MediaCommand::Play => self.playing = true,
            MediaCommand::Pause => self.playing = false,
            MediaCommand::Previous => {
                self.track = (self.track + MOCK_TRACKS.len() - 1) % MOCK_TRACKS.len();
                self.position_ms = 0;
                self.refresh_track_assets();
            }
            MediaCommand::Next => {
                self.track = (self.track + 1) % MOCK_TRACKS.len();
                self.position_ms = 0;
                self.refresh_track_assets();
            }
            MediaCommand::Seek(ms) => {
                self.position_ms = ms.min(self.current_track().duration_ms);
            }
        }
        self.last_tick = now;
    }

    fn snapshot(&mut self, now: Instant) -> MediaSnapshot {
        self.advance(now);
        let track = self.current_track();
        MediaSnapshot {
            active: true,
            title: track.title.to_string(),
            artist: track.artist.to_string(),
            album: String::new(),
            playing: self.playing,
            position_ms: self.position_ms,
            duration_ms: track.duration_ms,
            can_prev: true,
            can_next: true,
            can_seek: true,
            artwork: self.artwork.clone(),
            lyrics: self.lyrics.clone(),
            accent: self.accent,
            source_icon: None,
            lyric_position_offset_ms: 0,
        }
    }
}

/// 生成模拟专辑封面（预乘 BGRA + 圆角遮罩），用于控制台不依赖外部曲库地调试封面绘制。
fn make_mock_artwork(style: u8, id: u64) -> ImageData {
    let size = ARTWORK_SIZE;
    let mut pixels = vec![0u8; (size * size * 4) as usize];
    for y in 0..size {
        for x in 0..size {
            let fx = x as f32 / size as f32;
            let fy = y as f32 / size as f32;
            let dx = fx - 0.62;
            let dy = fy - 0.34;
            let orb = (-(dx * dx + dy * dy) * 16.0).exp();
            let (r, g, b) = if style == 0 {
                (
                    (0.16 + 0.32 * fx + 0.20 * (1.0 - fy) + 0.48 * orb).min(1.0),
                    (0.18 + 0.15 * fy + 0.12 * fx + 0.40 * orb).min(1.0),
                    (0.44 + 0.28 * (1.0 - fx) + 0.14 * fy + 0.36 * orb).min(1.0),
                )
            } else {
                (
                    (0.10 + 0.50 * fx + 0.28 * (1.0 - fy) + 0.34 * orb).min(1.0),
                    (0.22 + 0.34 * fx + 0.22 * fy + 0.36 * orb).min(1.0),
                    (0.32 + 0.22 * (1.0 - fx) + 0.20 * (1.0 - fy) + 0.34 * orb).min(1.0),
                )
            };
            let index = ((y * size + x) * 4) as usize;
            pixels[index] = (b * 255.0).round() as u8;
            pixels[index + 1] = (g * 255.0).round() as u8;
            pixels[index + 2] = (r * 255.0).round() as u8;
            pixels[index + 3] = 255;
        }
    }
    apply_rounded_corner_mask(&mut pixels, size, ARTWORK_CORNER_RATIO);
    ImageData::new(id, size, size, Arc::from(pixels))
}

/// 判断 AUMID 是否属于酷狗、网易云音乐、QQ 音乐这三大音乐平台。
fn is_priority_music_aumid(aumid: &str) -> bool {
    aumid.to_ascii_lowercase().contains("kugou")
        || netease::is_netease_aumid(aumid)
        || qqmusic::is_qqmusic_aumid(aumid)
}

/// 媒体会话排序权重：同播放状态下三大音乐平台优先，播放中优先于暂停中。
fn media_session_rank(
    priority_platform: bool,
    status: GlobalSystemMediaTransportControlsSessionPlaybackStatus,
) -> Option<u8> {
    match status {
        GlobalSystemMediaTransportControlsSessionPlaybackStatus::Playing => {
            Some(if priority_platform { 3 } else { 2 })
        }
        GlobalSystemMediaTransportControlsSessionPlaybackStatus::Paused => {
            Some(if priority_platform { 1 } else { 0 })
        }
        _ => None,
    }
}

fn poll_sessions(
    manager: &GlobalSystemMediaTransportControlsSessionManager,
    current_session: &mut Option<GlobalSystemMediaTransportControlsSession>,
    artwork: &mut ArtworkCache,
    app_icons: &mut AppIconCache,
) -> MediaSnapshot {
    let Ok(sessions) = manager.GetSessions() else {
        *current_session = None;
        return MediaSnapshot::default();
    };
    let count = sessions.Size().unwrap_or(0);
    let mut candidates = Vec::new();

    for index in 0..count {
        let Ok(session) = sessions.GetAt(index) else {
            continue;
        };
        let status = session
            .GetPlaybackInfo()
            .ok()
            .and_then(|info| info.PlaybackStatus().ok())
            .unwrap_or(GlobalSystemMediaTransportControlsSessionPlaybackStatus::Closed);
        let priority_platform = session
            .SourceAppUserModelId()
            .ok()
            .map(|id| is_priority_music_aumid(&id.to_string_lossy()))
            .unwrap_or(false);
        if let Some(rank) = media_session_rank(priority_platform, status) {
            candidates.push((rank, session));
        }
    }
    // 稳定排序：同权重会话保持系统返回顺序；三大音乐平台始终排在其它媒体之前。
    candidates.sort_by(|left, right| right.0.cmp(&left.0));

    for (_, session) in candidates {
        if let Some(snapshot) = snapshot_from_session(&session, artwork, app_icons) {
            *current_session = Some(session);
            return snapshot;
        }
    }

    *current_session = None;
    MediaSnapshot::default()
}

fn snapshot_from_session(
    session: &GlobalSystemMediaTransportControlsSession,
    artwork: &mut ArtworkCache,
    app_icons: &mut AppIconCache,
) -> Option<MediaSnapshot> {
    let info = session.GetPlaybackInfo().ok()?;
    let status = info.PlaybackStatus().ok()?;
    let playing = status == GlobalSystemMediaTransportControlsSessionPlaybackStatus::Playing;
    let paused = status == GlobalSystemMediaTransportControlsSessionPlaybackStatus::Paused;
    if !playing && !paused {
        return None;
    }

    let properties = session.TryGetMediaPropertiesAsync().ok()?.join().ok()?;
    let title = properties
        .Title()
        .map(|value| value.to_string_lossy().trim().to_string())
        .unwrap_or_default();
    if title.is_empty() {
        return None;
    }
    let mut artist = properties
        .Artist()
        .map(|value| value.to_string_lossy().trim().to_string())
        .unwrap_or_default();
    if artist.is_empty() {
        artist = properties
            .AlbumArtist()
            .map(|value| value.to_string_lossy().trim().to_string())
            .unwrap_or_default();
    }
    let album = properties
        .AlbumTitle()
        .map(|value| value.to_string_lossy().trim().to_string())
        .unwrap_or_default();

    let (mut position_ms, mut duration_ms) = (0u64, 0u64);
    if let Ok(timeline) = session.GetTimelineProperties() {
        let start = timeline.StartTime().map(|time| time.Duration).unwrap_or(0);
        let end = timeline.EndTime().map(|time| time.Duration).unwrap_or(0);
        let position = timeline.Position().map(|time| time.Duration).unwrap_or(0);
        duration_ms = ((end - start).max(0) / 10_000) as u64;
        position_ms = ((position - start).max(0) / 10_000) as u64;
        if duration_ms > 0 {
            position_ms = position_ms.min(duration_ms);
        }
    }

    let controls = info.Controls().ok();
    let can_prev = controls
        .as_ref()
        .and_then(|controls| controls.IsPreviousEnabled().ok())
        .unwrap_or(true);
    let can_next = controls
        .as_ref()
        .and_then(|controls| controls.IsNextEnabled().ok())
        .unwrap_or(true);
    let can_seek = controls
        .as_ref()
        .and_then(|controls| controls.IsPlaybackPositionEnabled().ok())
        .unwrap_or(false);

    let source_aumid = session
        .SourceAppUserModelId()
        .ok()
        .map(|value| value.to_string_lossy().trim().to_string())
        .filter(|value| !value.is_empty());
    let track_key = format!("{title}\0{artist}");
    let (artwork, artwork_accent) = artwork.resolve(&properties, &track_key);
    let (source_icon, icon_accent) = if artwork.is_none() {
        app_icons.resolve(source_aumid.as_deref())
    } else {
        (None, None)
    };
    let accent = artwork_accent.or(icon_accent);

    Some(MediaSnapshot {
        active: true,
        title,
        artist,
        album,
        playing,
        position_ms,
        duration_ms,
        can_prev,
        can_next,
        can_seek,
        artwork,
        lyrics: None,
        accent,
        source_icon,
        lyric_position_offset_ms: 0,
    })
}

fn load_artwork(
    properties: &GlobalSystemMediaTransportControlsSessionMediaProperties,
    id: u64,
) -> Option<ImageData> {
    let thumbnail = properties.Thumbnail().ok()?;
    let stream = thumbnail.OpenReadAsync().ok()?.join().ok()?;
    let decoder = BitmapDecoder::CreateAsync(&stream).ok()?.join().ok()?;
    decode_artwork_frame(&decoder, id)
}

fn decode_artwork_bytes(bytes: &[u8], id: u64) -> Option<ImageData> {
    let stream = InMemoryRandomAccessStream::new().ok()?;
    let writer = DataWriter::CreateDataWriter(&stream).ok()?;
    writer.WriteBytes(bytes).ok()?;
    writer.StoreAsync().ok()?.join().ok()?;
    let _ = writer.DetachStream();
    drop(writer);
    stream.Seek(0).ok()?;
    let decoder = BitmapDecoder::CreateAsync(&stream).ok()?.join().ok()?;
    decode_artwork_frame(&decoder, id)
}

fn decode_artwork_frame(decoder: &BitmapDecoder, id: u64) -> Option<ImageData> {
    let frame = decoder.GetFrameAsync(0).ok()?.join().ok()?;
    let width = frame.PixelWidth().ok()?;
    let height = frame.PixelHeight().ok()?;
    if width == 0 || height == 0 {
        return None;
    }
    // 注意：Windows.Graphics.Imaging 的 BitmapTransform 同时设置 Bounds 与
    // ScaledWidth/ScaledHeight 时，实测缩放不会生效（酷狗 SMTC 的 120×120 PNG 仍返回
    // 120×120 像素，旧的长度校验因此失败并丢失封面）。这里不设 Bounds：按比例把短边缩放到
    // ARTWORK_SIZE（长边保持比例），再在 CPU 上居中裁剪为正方形，只需一次解码且不变形。
    let (scaled_w, scaled_h) = artwork_scaled_dimensions(width, height, ARTWORK_SIZE);
    let transform = BitmapTransform::new().ok()?;
    transform.SetScaledWidth(scaled_w).ok()?;
    transform.SetScaledHeight(scaled_h).ok()?;
    transform
        .SetInterpolationMode(BitmapInterpolationMode::Fant)
        .ok()?;
    let provider = frame
        .GetPixelDataTransformedAsync(
            BitmapPixelFormat::Bgra8,
            BitmapAlphaMode::Premultiplied,
            &transform,
            // 忽略 EXIF 旋转以保证输出像素尺寸与 PixelWidth/PixelHeight 一致；
            // SMTC 缩略图/网易云 CDN 封面通常已按正确方向生成。
            ExifOrientationMode::IgnoreExifOrientation,
            ColorManagementMode::ColorManageToSRgb,
        )
        .ok()?
        .join()
        .ok()?;
    let data = provider.DetachPixelData().ok()?;
    let mut pixels = center_crop_square(&data, scaled_w, scaled_h, ARTWORK_SIZE)?;
    apply_rounded_corner_mask(&mut pixels, ARTWORK_SIZE, ARTWORK_CORNER_RATIO);
    Some(ImageData::new(
        id,
        ARTWORK_SIZE,
        ARTWORK_SIZE,
        Arc::from(pixels),
    ))
}

/// 按原始宽高比计算缩放后的像素尺寸：短边恰好为 `target`，长边保持比例且不小于 `target`。
///
/// 用 `u64` 中间值避免大尺寸封面乘法溢出；取整误差最多 1px，由后续居中裁剪吸收。
fn artwork_scaled_dimensions(width: u32, height: u32, target: u32) -> (u32, u32) {
    let side = width.min(height).max(1) as u64;
    let target = target.max(1) as u64;
    let scaled_w = ((width as u64 * target + side / 2) / side).max(target) as u32;
    let scaled_h = ((height as u64 * target + side / 2) / side).max(target) as u32;
    (scaled_w, scaled_h)
}

/// 从预乘 BGRA 图像中居中裁剪出 `target × target` 的正方形像素数据。
///
/// 输入尺寸必须不小于 `target`，且 `data` 长度至少为 `width * height * 4`，否则返回 `None`。
fn center_crop_square(data: &[u8], width: u32, height: u32, target: u32) -> Option<Vec<u8>> {
    if target == 0 || width < target || height < target {
        return None;
    }
    let expected = (width as usize)
        .checked_mul(height as usize)?
        .checked_mul(4)?;
    if data.len() < expected {
        return None;
    }
    let (width, height, target) = (width as usize, height as usize, target as usize);
    let offset_x = (width - target) / 2;
    let offset_y = (height - target) / 2;
    let row_bytes = target * 4;
    let mut pixels = vec![0u8; row_bytes * target];
    for row in 0..target {
        let src_start = ((row + offset_y) * width + offset_x) * 4;
        let dst_start = row * row_bytes;
        pixels[dst_start..dst_start + row_bytes]
            .copy_from_slice(&data[src_start..src_start + row_bytes]);
    }
    Some(pixels)
}

/// 给预乘 alpha 的 BGRA 图像应用圆角抗锯齿遮罩（乘所有通道，保持预乘关系）。
pub(crate) fn apply_rounded_corner_mask(pixels: &mut [u8], size: u32, radius_ratio: f32) {
    let n = size as f32;
    let radius = (n * radius_ratio).clamp(0.0, n * 0.5);
    let half = n * 0.5;
    let inset = half - radius;
    for y in 0..size {
        let py = y as f32 + 0.5;
        for x in 0..size {
            let px = x as f32 + 0.5;
            let qx = (px - half).abs() - inset;
            let qy = (py - half).abs() - inset;
            let outside =
                (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt() + qx.max(qy).min(0.0) - radius;
            let coverage = (0.5 - outside).clamp(0.0, 1.0);
            if coverage < 1.0 {
                let index = ((y * size + x) * 4) as usize;
                for channel in 0..4 {
                    pixels[index + channel] =
                        (pixels[index + channel] as f32 * coverage).round() as u8;
                }
            }
        }
    }
}

fn netease_hotkey_action(command: MediaCommand, playing: bool) -> Option<NeteaseHotkeyAction> {
    match command {
        MediaCommand::Previous => Some(NeteaseHotkeyAction::Prev),
        MediaCommand::Toggle => Some(NeteaseHotkeyAction::PlayPause),
        MediaCommand::Play => (!playing).then_some(NeteaseHotkeyAction::PlayPause),
        MediaCommand::Pause => playing.then_some(NeteaseHotkeyAction::PlayPause),
        MediaCommand::Next => Some(NeteaseHotkeyAction::Next),
        MediaCommand::Seek(_) => None,
    }
}

fn apply_command(session: &GlobalSystemMediaTransportControlsSession, command: MediaCommand) {
    let result = match command {
        MediaCommand::Previous => session
            .TrySkipPreviousAsync()
            .and_then(|operation| operation.join().map(|_| ())),
        MediaCommand::Toggle => session
            .TryTogglePlayPauseAsync()
            .and_then(|operation| operation.join().map(|_| ())),
        MediaCommand::Play => session
            .TryPlayAsync()
            .and_then(|operation| operation.join().map(|_| ())),
        MediaCommand::Pause => session
            .TryPauseAsync()
            .and_then(|operation| operation.join().map(|_| ())),
        MediaCommand::Next => session
            .TrySkipNextAsync()
            .and_then(|operation| operation.join().map(|_| ())),
        MediaCommand::Seek(position_ms) => session
            .TryChangePlaybackPositionAsync(position_ms as i64 * 10_000)
            .and_then(|operation| operation.join().map(|_| ())),
    };
    let _ = result;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native::lyrics::LyricLine;

    #[test]
    fn rounded_mask_clears_corners_and_keeps_center() {
        let size = 16u32;
        let mut pixels = vec![255u8; (size * size * 4) as usize];
        apply_rounded_corner_mask(&mut pixels, size, 16.0 / 58.0);
        assert_eq!(pixels[0], 0);
        let center = ((8 * size + 8) * 4) as usize;
        assert_eq!(pixels[center + 3], 255);
        assert_eq!(pixels[center], 255);
    }

    #[test]
    fn prioritizes_three_music_platform_sessions_over_other_media() {
        use GlobalSystemMediaTransportControlsSessionPlaybackStatus as Status;
        assert!(is_priority_music_aumid("Kugou.exe"));
        assert!(is_priority_music_aumid("cloudmusic.exe"));
        assert!(is_priority_music_aumid("网易云音乐"));
        assert!(is_priority_music_aumid("Tencent.QQMusic"));
        assert!(is_priority_music_aumid("QQ音乐"));
        assert!(!is_priority_music_aumid("MSEdge"));
        assert!(!is_priority_music_aumid("Chrome"));
        assert!(!is_priority_music_aumid("PotPlayerMini64.exe"));
        assert_eq!(media_session_rank(true, Status::Playing), Some(3));
        assert_eq!(media_session_rank(false, Status::Playing), Some(2));
        assert_eq!(media_session_rank(true, Status::Paused), Some(1));
        assert_eq!(media_session_rank(false, Status::Paused), Some(0));
        assert_eq!(media_session_rank(true, Status::Closed), None);
        assert_eq!(media_session_rank(true, Status::Stopped), None);
    }

    #[test]
    fn maps_media_commands_to_netease_hotkeys() {
        assert_eq!(
            netease_hotkey_action(MediaCommand::Previous, true),
            Some(NeteaseHotkeyAction::Prev)
        );
        assert_eq!(
            netease_hotkey_action(MediaCommand::Next, false),
            Some(NeteaseHotkeyAction::Next)
        );
        assert_eq!(
            netease_hotkey_action(MediaCommand::Toggle, true),
            Some(NeteaseHotkeyAction::PlayPause)
        );
        assert_eq!(
            netease_hotkey_action(MediaCommand::Play, false),
            Some(NeteaseHotkeyAction::PlayPause)
        );
        assert_eq!(netease_hotkey_action(MediaCommand::Play, true), None);
        assert_eq!(
            netease_hotkey_action(MediaCommand::Pause, true),
            Some(NeteaseHotkeyAction::PlayPause)
        );
        assert_eq!(netease_hotkey_action(MediaCommand::Pause, false), None);
        assert_eq!(
            netease_hotkey_action(MediaCommand::Seek(30_000), true),
            None
        );
    }

    #[test]
    fn decodes_artwork_bytes_from_rendered_png() {
        unsafe {
            let _ = RoInitialize(RO_INIT_MULTITHREADED);
        }
        let path = std::env::temp_dir().join("winx-netease-artwork-test.png");
        let _ = std::fs::remove_file(&path);
        winx_ui::render_to_png(&path, 32, 32, 96.0, |gfx| {
            gfx.clear(winx_ui::gfx::Color::rgb(0x336699));
        })
        .expect("应渲染测试 PNG");
        let bytes = std::fs::read(&path).expect("应读取测试 PNG");
        let image = decode_artwork_bytes(&bytes, 0x1234).expect("应解码封面字节");
        assert_eq!(image.id, 0x1234);
        assert_eq!((image.width, image.height), (ARTWORK_SIZE, ARTWORK_SIZE));
        assert!(image.pixels.chunks_exact(4).any(|pixel| pixel[3] > 0));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn mock_media_advances_cycles_and_honors_commands() {
        let mut mock = MockMedia::new();
        mock.set_enabled(true);
        let t0 = Instant::now();
        mock.last_tick = t0;
        let first = mock.snapshot(t0 + Duration::from_millis(500));
        assert!(first.active && first.playing);
        assert_eq!(first.title, "夜曲");
        assert_eq!(first.position_ms, 75_500);
        assert!(first.artwork.is_some());
        assert!(first.accent.is_some());

        mock.apply(MediaCommand::Pause, t0 + Duration::from_millis(600));
        let paused = mock.snapshot(t0 + Duration::from_secs(2));
        assert!(!paused.playing);
        assert_eq!(paused.position_ms, 75_600);

        mock.apply(MediaCommand::Next, t0 + Duration::from_secs(2));
        let second = mock.snapshot(t0 + Duration::from_secs(2));
        assert_eq!(second.title, "晴天");
        assert_eq!(second.position_ms, 0);
        assert!(second.artwork.is_none());

        mock.apply(MediaCommand::Seek(100_000), t0 + Duration::from_secs(2));
        mock.apply(MediaCommand::Play, t0 + Duration::from_secs(2));
        let seeked = mock.snapshot(t0 + Duration::from_millis(2_250));
        assert_eq!(seeked.title, "晴天");
        assert!(seeked.playing);
        assert_eq!(seeked.position_ms, 100_250);

        mock.apply(
            MediaCommand::Seek(268_000),
            t0 + Duration::from_millis(2_500),
        );
        let wrapped = mock.snapshot(t0 + Duration::from_millis(5_000));
        assert_eq!(wrapped.title, "海阔天空");
        assert_eq!(wrapped.position_ms, 1_500);
        assert!(wrapped.artwork.is_some());
    }

    #[test]
    fn artwork_scaling_preserves_aspect_ratio() {
        assert_eq!(artwork_scaled_dimensions(120, 120, 160), (160, 160));
        assert_eq!(artwork_scaled_dimensions(1920, 1080, 160), (284, 160));
        assert_eq!(artwork_scaled_dimensions(1080, 1920, 160), (160, 284));
        assert_eq!(artwork_scaled_dimensions(64, 64, 160), (160, 160));
    }

    #[test]
    fn artwork_center_crop_takes_middle_square() {
        // 4×2 图像，每个像素用其 (x, y) 编码以便验证裁剪位置。
        let mut data = vec![0u8; 4 * 2 * 4];
        for y in 0..2u8 {
            for x in 0..4u8 {
                let index = ((y as usize * 4 + x as usize) * 4) as usize;
                data[index] = x;
                data[index + 1] = y;
                data[index + 2] = 99;
                data[index + 3] = 255;
            }
        }
        let cropped = center_crop_square(&data, 4, 2, 2).expect("应裁剪出 2×2");
        assert_eq!(cropped.len(), 2 * 2 * 4);
        // 居中裁剪应取 x=1,2 两列、y=0,1 两行。
        assert_eq!(&cropped[0..4], &[1, 0, 99, 255]);
        assert_eq!(&cropped[4..8], &[2, 0, 99, 255]);
        assert_eq!(&cropped[8..12], &[1, 1, 99, 255]);
        assert_eq!(&cropped[12..16], &[2, 1, 99, 255]);
        assert!(center_crop_square(&cropped, 2, 2, 3).is_none());
        assert!(center_crop_square(&data[..8], 4, 2, 2).is_none());
    }

    #[test]
    fn fallback_clock_keeps_metadata_duration_over_inferred_lyric_duration() {
        let mut extras = MediaExtras::new();
        let mut snapshot = MediaSnapshot {
            active: true,
            title: "UTC_TEST_METADATA_DURATION".to_string(),
            artist: "UTC_TEST_ARTIST".to_string(),
            playing: true,
            duration_ms: 210_000,
            ..MediaSnapshot::default()
        };
        extras.lyrics = Some(Arc::new(Lyrics {
            total_ms: Some(90_000),
            lines: vec![LyricLine {
                start_ms: 0,
                end_ms: 90_000,
                text: "test".to_string(),
                words: Vec::new(),
            }],
        }));
        extras.apply(&mut snapshot, false, Instant::now());
        assert_eq!(snapshot.duration_ms, 210_000);
    }

    #[test]
    fn fallback_clock_estimates_progress_and_resets_on_track_change() {
        let mut extras = MediaExtras::new();
        let mut snapshot = MediaSnapshot {
            active: true,
            title: "模拟曲目".to_string(),
            artist: "测试歌手".to_string(),
            playing: true,
            duration_ms: 0,
            can_prev: true,
            can_next: true,
            can_seek: true,
            ..MediaSnapshot::default()
        };
        let t0 = Instant::now();
        extras.apply(&mut snapshot, false, t0);
        assert_eq!(snapshot.position_ms, 0);
        assert!(!snapshot.can_seek);

        extras.lyrics = Some(Arc::new(Lyrics {
            total_ms: Some(200_000),
            lines: vec![LyricLine {
                start_ms: 0,
                end_ms: 10_000,
                text: "第一句".to_string(),
                words: Vec::new(),
            }],
        }));
        let t1 = t0 + Duration::from_secs(2);
        extras.apply(&mut snapshot, false, t1);
        assert_eq!(snapshot.duration_ms, 200_000);
        assert_eq!(snapshot.position_ms, 2_000);
        assert!(snapshot.lyrics.is_some());
        assert_eq!(
            snapshot.lyrics.as_ref().unwrap().current_text(2_000),
            Some("第一句")
        );

        snapshot.playing = false;
        let t2 = t1 + Duration::from_secs(1);
        extras.apply(&mut snapshot, false, t2);
        assert_eq!(snapshot.position_ms, 3_000);
        let t3 = t2 + Duration::from_secs(2);
        extras.apply(&mut snapshot, false, t3);
        assert_eq!(snapshot.position_ms, 3_000);

        // 播放器给出精确时间轴时停止估算并沿用其 seek 能力。
        snapshot.playing = true;
        snapshot.duration_ms = 210_000;
        snapshot.position_ms = 50_000;
        snapshot.can_seek = true;
        let mut t4 = t3 + Duration::from_millis(500);
        extras.apply(&mut snapshot, true, t4);
        assert_eq!(snapshot.position_ms, 50_000);
        assert_eq!(snapshot.duration_ms, 210_000);
        assert!(snapshot.can_seek);

        // 切歌后回退时钟从 0 重新开始，歌词缓存清空。
        snapshot.title = "下一首".to_string();
        snapshot.duration_ms = 0;
        snapshot.position_ms = 0;
        snapshot.can_seek = false;
        t4 += Duration::from_secs(3);
        extras.apply(&mut snapshot, false, t4);
        assert_eq!(snapshot.position_ms, 0);
        assert!(snapshot.lyrics.is_none());
        assert!(!snapshot.can_seek);
    }

    #[test]
    fn first_observation_anchors_progress_from_lyric_file_mtime() {
        let mut extras = MediaExtras::new();
        let mut snapshot = MediaSnapshot {
            active: true,
            title: "初始曲目".to_string(),
            artist: "测试歌手".to_string(),
            playing: true,
            can_seek: true,
            ..MediaSnapshot::default()
        };
        let t0 = Instant::now();
        extras.apply(&mut snapshot, false, t0);
        assert_eq!(snapshot.position_ms, 0);

        // 模拟歌词文件在 75 秒前写入/更新（酷狗开始播放时会更新缓存文件）。
        extras.lyrics = Some(Arc::new(Lyrics {
            total_ms: Some(200_000),
            lines: vec![LyricLine {
                start_ms: 0,
                end_ms: 10_000,
                text: "第一句".to_string(),
                words: Vec::new(),
            }],
        }));
        extras.lyrics_modified = Some(SystemTime::now() - Duration::from_secs(75));
        extras.apply(&mut snapshot, false, t0 + Duration::from_millis(10));
        assert_eq!(snapshot.duration_ms, 200_000);
        assert!(
            snapshot.position_ms >= 74_900 && snapshot.position_ms <= 75_600,
            "anchored position={}",
            snapshot.position_ms
        );

        // 运行中观察到切歌时不使用 mtime，直接从 0 起步并发进。
        snapshot.title = "下一首".to_string();
        snapshot.duration_ms = 0;
        snapshot.position_ms = 0;
        snapshot.can_seek = false;
        let t1 = t0 + Duration::from_millis(20);
        extras.apply(&mut snapshot, false, t1);
        assert_eq!(snapshot.position_ms, 0);
        assert!(snapshot.lyrics.is_none());

        extras.lyrics = Some(Arc::new(Lyrics {
            total_ms: Some(200_000),
            lines: vec![],
        }));
        extras.lyrics_modified = Some(SystemTime::now() - Duration::from_secs(50));
        extras.apply(&mut snapshot, false, t1 + Duration::from_millis(10));
        assert_eq!(snapshot.duration_ms, 200_000);
        assert!(
            snapshot.position_ms < 100,
            "track change must not use stale mtime anchor: {}",
            snapshot.position_ms
        );
    }

    #[test]
    fn kugou_second_precision_samples_blend_smoothly() {
        let t0 = Instant::now();
        let anchor = KugouAnchor {
            key: "k".to_string(),
            position_ms: 91_000,
            duration_ms: 229_000,
            last_tick: t0,
            playing: true,
            last_ui_position_ms: 91_000,
        };
        // 同一显示秒（界面仍显示 01:31）内保持平滑外推，不向回跳。
        assert_eq!(
            blend_kugou_sample(
                Some(&anchor),
                "k",
                91_000,
                229_000,
                true,
                t0 + Duration::from_millis(500)
            ),
            91_500
        );
        // 新显示秒与预测一致。
        assert_eq!(
            blend_kugou_sample(
                Some(&anchor),
                "k",
                92_000,
                229_000,
                true,
                t0 + Duration::from_secs(1)
            ),
            92_000
        );
        // 界面时间领先于预测时向前对齐。
        assert_eq!(
            blend_kugou_sample(
                Some(&anchor),
                "k",
                93_500,
                229_000,
                true,
                t0 + Duration::from_millis(500)
            ),
            93_500
        );
        // 大幅向后拖动（seek）立即采纳。
        assert_eq!(
            blend_kugou_sample(
                Some(&anchor),
                "k",
                10_000,
                229_000,
                true,
                t0 + Duration::from_millis(500)
            ),
            10_000
        );
        // 标签值长时间不刷新时继续按本地时钟外推，不回退。
        assert_eq!(
            blend_kugou_sample(
                Some(&anchor),
                "k",
                91_000,
                229_000,
                true,
                t0 + Duration::from_secs(3)
            ),
            94_000
        );
        // 暂停时若标签发生变化则对齐显示时间；没有变化则保持当前锚点。
        assert_eq!(
            blend_kugou_sample(
                Some(&anchor),
                "k",
                95_000,
                229_000,
                false,
                t0 + Duration::from_millis(500)
            ),
            95_000
        );
        // 刚暂停且界面标签尚未刷新：推进到暂停时刻，不因旧标签向回跳。
        assert_eq!(
            blend_kugou_sample(
                Some(&anchor),
                "k",
                91_000,
                229_000,
                false,
                t0 + Duration::from_millis(500)
            ),
            91_500
        );
        let paused = KugouAnchor {
            playing: false,
            position_ms: 91_500,
            last_ui_position_ms: 91_000,
            ..anchor.clone()
        };
        // 已暂停且标签未变化：位置保持不动。
        assert_eq!(
            blend_kugou_sample(
                Some(&paused),
                "k",
                91_000,
                229_000,
                false,
                t0 + Duration::from_secs(3)
            ),
            91_500
        );
        // 切歌（key 变化）不沿用旧锚点。
        assert_eq!(
            blend_kugou_sample(Some(&anchor), "other", 5_000, 229_000, true, t0),
            5_000
        );
    }
}
