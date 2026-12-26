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
//! 封面方面，SMTC 缩略图会按内容指纹持续检测延迟更新（避免酷狗默认占位图被永久缓存），
//! 酷狗曲目另有本地 `ImagesCache/AlbumImg` 与在线接口兜底。

pub(crate) mod accent;
pub(crate) mod adapters;
pub(crate) mod app_icon;
mod artwork;
pub(crate) mod audio;
mod extras;
pub(crate) mod image_decode;
mod mock;
mod session;
#[cfg(test)]
mod tests;
mod volume;

use std::ffi::c_void;
use std::sync::{mpsc, Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSession, GlobalSystemMediaTransportControlsSessionManager,
};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::System::WinRT::{RoInitialize, RoUninitialize, RO_INIT_MULTITHREADED};
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_APP};
use winx_ui::gfx::ImageData;

use self::accent::CoverAccent;
use self::adapters::douyin;
use self::adapters::douyin::browser::DouyinBrowserMonitor;
use self::adapters::kugou::cover as kugou_cover;
use self::adapters::kugou::position::{apply_kugou_ui_position, KugouAnchor, KugouPositionMonitor};
use self::adapters::netease;
use self::adapters::qqmusic;
use self::audio::{AudioVisualizer, SPECTRUM_BANDS};
use self::volume::VolumeController;
use crate::native::lyrics::Lyrics;
use crate::native::platform::douyin_window;
use crate::native::VolumeState;
use artwork::{AppIconCache, ArtworkCache};
use extras::{DouyinPosition, MediaExtras};
use mock::{apply_mock_volume, mock_volume_default, MockMedia};
use session::{apply_command, netease_hotkey_action, poll_sessions};

/// 媒体快照变化或定时刷新时由工作线程投递给窗口线程的消息。
pub const WM_APP_MEDIA: u32 = WM_APP + 4;

const POLL_INTERVAL: Duration = Duration::from_millis(500);
const COMMAND_SETTLE: Duration = Duration::from_millis(120);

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
    /// 设置当前音乐播放应用的会话主音量（0..=100）。
    SetVolume(u8),
    /// 在当前音乐应用音量上叠加步进百分比（如滚轮每格 ±2）。
    VolumeStep(i16),
    /// 切换当前音乐播放应用的会话静音。
    ToggleMute,
}

impl MediaCommand {
    /// 是否为应用会话音量命令（由媒体工作线程按当前媒体来源应用直接处理）。
    pub fn is_volume(self) -> bool {
        matches!(
            self,
            Self::SetVolume(_) | Self::VolumeStep(_) | Self::ToggleMute
        )
    }
}

/// 纯数据快照，UI 线程只读取它，不直接接触 WinRT。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MediaSnapshot {
    pub active: bool,
    pub title: String,
    pub artist: String,
    /// 专辑名（SMTC AlbumTitle；用于区分同名不同版本曲目，例如录音室版 / Live 版）。
    pub album: String,
    /// SMTC AlbumArtist（酷狗常在此字段返回带书名号的专辑名，用于匹配本地封面缓存）。
    pub album_artist: String,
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
    /// 当前音乐播放应用的会话音量百分比（0..=100）与静音状态；
    /// 当前媒体应用没有可调节的音频会话时 `volume_available=false`。
    pub volume_available: bool,
    pub volume_percent: u8,
    pub volume_muted: bool,
    /// 歌词查找位置相对播放进度的偏移（毫秒）。QQ 音乐 VIP 试听时 SMTC 只报告 60 秒片段内
    /// 相对进度，歌词仍按整曲时间轴高亮，因此查歌词时叠加试听片段在原曲中的起点；
    /// 进度条仍显示片段进度。
    pub lyric_position_offset_ms: u64,
    /// 当前是否为直播内容（如抖音直播间）：展开面板用直播徽标替代进度条，不响应进度拖动。
    pub is_live: bool,
    /// 直播状态文案（如「直播中 · 8人观看」「直播已结束」）；非直播为空。
    pub live_label: String,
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

    /// 当前音乐播放应用的会话音量与静音状态（来自工作线程最新快照）。
    pub fn volume_state(&self) -> VolumeState {
        let snapshot = self.snapshot();
        VolumeState {
            available: snapshot.volume_available,
            percent: snapshot.volume_percent,
            muted: snapshot.volume_muted,
        }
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
    let mut volume = VolumeController::new();
    let mut current_app_aumid: Option<String> = None;
    let mut douyin_monitor = DouyinBrowserMonitor::new();
    let mut active_douyin_quick = false;
    let mut mock_volume = mock_volume_default();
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
                douyin_monitor.reset();
                active_douyin_quick = false;
                if enabled {
                    mock_volume = mock_volume_default();
                } else {
                    current_session = None;
                }
                current_app_aumid = None;
                next_poll = Instant::now();
            }
            Ok(WorkerCommand::Media(command)) => {
                if command.is_volume() {
                    // 只调节当前音乐播放应用在音量合成器中的独立会话，不改变系统总音量。
                    // 直接执行并更新共享快照，避免等待下一轮 SMTC 轮询造成滑块延迟。
                    let state = if mock.enabled {
                        apply_mock_volume(&mut mock_volume, command);
                        mock_volume
                    } else {
                        let target = current_app_aumid.as_deref();
                        match command {
                            MediaCommand::SetVolume(percent) => volume.set_percent(percent, target),
                            MediaCommand::VolumeStep(delta) => volume.step(delta, target),
                            MediaCommand::ToggleMute => volume.toggle_mute(target),
                            _ => volume.read_for_app(target),
                        }
                    };
                    if merge_volume_state(&shared, &mut last, state) {
                        unsafe {
                            let hwnd = HWND(hwnd as *mut c_void);
                            let _ = PostMessageW(Some(hwnd), WM_APP_MEDIA, WPARAM(0), LPARAM(0));
                        }
                    }
                    next_poll = Instant::now() + COMMAND_SETTLE;
                } else if mock.enabled {
                    mock.apply(command, Instant::now());
                    next_poll = Instant::now();
                } else {
                    if active_douyin_quick {
                        // 快捷抖音窗口没有 SMTC 会话：播放/暂停/进度通过注入脚本控制页面视频。
                        if matches!(
                            command,
                            MediaCommand::Toggle
                                | MediaCommand::Play
                                | MediaCommand::Pause
                                | MediaCommand::Seek(_)
                        ) {
                            let _ = douyin_window::send_media_command(command);
                        }
                    } else if let Some(session) = &current_session {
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
                .is_some_and(kugou_cover::is_kugou_aumid);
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
                        album_artist: String::new(),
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
                        volume_available: false,
                        volume_percent: 0,
                        volume_muted: false,
                        lyric_position_offset_ms: 0,
                        is_live: false,
                        live_label: String::new(),
                    };
                    current_session = None;
                    is_kugou = false;
                    is_netease = true;
                    is_qqmusic = false;
                    used_netease_fallback = true;
                }
            }
            netease_fallback = used_netease_fallback;

            // 抖音网页端：优先使用快捷抖音窗口注入脚本回报的实时状态；否则在 SMTC 来源为
            // 浏览器时通过 UI Automation 被动探测当前抖音页面。三大音乐平台正在播放时保持优先。
            let priority_music_playing =
                snapshot.active && snapshot.playing && (is_kugou || is_netease || is_qqmusic);
            let quick_state = douyin_window::shared_bridge_state();
            let quick_content = quick_state
                .as_ref()
                .and_then(|state| state.content().map(|content| (state, content)));
            let quick_playing =
                quick_content.is_some() && quick_state.as_ref().is_some_and(|state| state.playing);
            let use_quick = quick_content.is_some()
                && !priority_music_playing
                && (quick_playing
                    || !snapshot.active
                    || (snapshot.title.contains("抖音") && !snapshot.playing));
            let mut douyin_input: Option<(douyin::DouyinContent, douyin::DouyinHints)> = None;
            let mut douyin_exact_position: Option<u64> = None;
            let mut douyin_sampled_position: Option<(u64, Instant)> = None;
            if let Some((state, content)) = quick_content.as_ref().filter(|_| use_quick) {
                let elapsed_ms = poll_now
                    .saturating_duration_since(state.received_at)
                    .as_millis() as u64;
                let mut position_ms = state.position_ms;
                if state.playing && !content.is_live() {
                    position_ms = position_ms.saturating_add(elapsed_ms);
                    if state.duration_ms > 0 {
                        position_ms = position_ms.min(state.duration_ms);
                    }
                }
                let keep_browser_icon = snapshot.active
                    && (snapshot.title.contains("抖音")
                        || source_aumid
                            .as_deref()
                            .is_some_and(douyin::browser::is_browser_aumid));
                let (source_icon, icon_accent) = if keep_browser_icon {
                    (snapshot.source_icon.clone(), snapshot.accent)
                } else {
                    let (icon, accent) = app_icons.resolve(Some("winx.exe"));
                    (icon, accent)
                };
                snapshot = MediaSnapshot {
                    active: true,
                    title: "抖音".to_string(),
                    artist: String::new(),
                    album: "抖音".to_string(),
                    album_artist: String::new(),
                    playing: state.playing,
                    position_ms,
                    duration_ms: if content.is_live() {
                        0
                    } else {
                        state.duration_ms
                    },
                    can_prev: false,
                    can_next: false,
                    can_seek: false,
                    artwork: None,
                    lyrics: None,
                    accent: icon_accent,
                    source_icon,
                    volume_available: false,
                    volume_percent: 0,
                    volume_muted: false,
                    lyric_position_offset_ms: 0,
                    is_live: false,
                    live_label: String::new(),
                };
                current_session = None;
                is_kugou = false;
                is_netease = false;
                is_qqmusic = false;
                douyin_input = Some((content.clone(), state.hints()));
                douyin_exact_position = Some(position_ms);
            } else if snapshot.active {
                let source_is_browser = source_aumid
                    .as_deref()
                    .is_some_and(douyin::browser::is_browser_aumid)
                    || snapshot.title.contains("抖音");
                if source_is_browser && !is_kugou && !is_netease && !is_qqmusic {
                    douyin_monitor.request_scan(source_aumid.as_deref(), poll_now);
                    if let Some(page) = douyin_monitor.latest() {
                        if let Some(content) = page.content() {
                            douyin_input = Some((content, page.hints()));
                            douyin_sampled_position =
                                page.position_ms.map(|position| (position, page.scanned_at));
                        }
                    }
                }
            }
            active_douyin_quick = use_quick && douyin_input.is_some();
            let is_douyin = douyin_input.is_some();

            // 记录当前音乐播放应用的 AUMID，用于定位它在音量合成器中的独立音频会话。
            // 快捷抖音窗口由 WebView2 播放：Chromium 音频服务运行在 msedgewebview2.exe 子进程，
            // 按该进程匹配其独立音量会话（只改快捷窗口所在 WebView2 的会话，不动系统总音量）。
            current_app_aumid = if active_douyin_quick {
                Some("msedgewebview2.exe".to_string())
            } else if snapshot.active {
                if used_netease_fallback || (is_netease && source_aumid.is_none()) {
                    Some("cloudmusic.exe".to_string())
                } else {
                    source_aumid.clone()
                }
            } else {
                None
            };
            let mut has_timeline = snapshot.duration_ms > 0;
            if active_douyin_quick {
                // 快捷抖音的进度由注入脚本精确给出，交给抖音适配器统一处理。
                has_timeline = false;
            } else if !has_timeline && snapshot.active {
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
                is_douyin,
            );
            if is_kugou {
                extras.apply_kugou_cover(&mut snapshot);
            }
            if let Some((content, hints)) = douyin_input.as_ref() {
                let douyin_position = if let Some(position_ms) = douyin_exact_position {
                    DouyinPosition::Exact(position_ms)
                } else if let Some((position_ms, sampled_at)) = douyin_sampled_position {
                    DouyinPosition::Sampled {
                        position_ms,
                        sampled_at,
                    }
                } else {
                    DouyinPosition::None
                };
                extras.apply_douyin(
                    &mut snapshot,
                    content,
                    hints,
                    poll_now,
                    has_timeline,
                    douyin_position,
                );
            }
        }
        let volume_state = if mock.enabled {
            mock_volume
        } else {
            volume.read_for_app(current_app_aumid.as_deref())
        };
        snapshot.volume_available = volume_state.available;
        snapshot.volume_percent = volume_state.percent;
        snapshot.volume_muted = volume_state.muted;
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

fn merge_volume_state(
    shared: &Arc<Mutex<MediaSnapshot>>,
    last: &mut MediaSnapshot,
    state: VolumeState,
) -> bool {
    last.volume_available = state.available;
    last.volume_percent = state.percent;
    last.volume_muted = state.muted;
    let Ok(mut guard) = shared.lock() else {
        return false;
    };
    let changed = guard.volume_available != state.available
        || guard.volume_percent != state.percent
        || guard.volume_muted != state.muted;
    if changed {
        guard.volume_available = state.available;
        guard.volume_percent = state.percent;
        guard.volume_muted = state.muted;
    }
    changed
}
