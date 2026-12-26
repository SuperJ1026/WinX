//! 媒体快照补充信息：本地/在线歌词、网易云/QQ 音乐封面、酷狗本地/在线封面与时间轴回退时钟。

use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use winx_ui::gfx::ImageData;

use super::accent::{self, CoverAccent};
use super::adapters::douyin::{self, DouyinContent, DouyinHints, DouyinMediaService};
use super::adapters::kugou::cover as kugou_cover;
use super::adapters::netease;
use super::adapters::netease::elog::{NeteaseHotkeyAction, NeteasePlayback};
use super::adapters::qqmusic;
use super::artwork::{artwork_fingerprint, decode_artwork_bytes};
use super::MediaSnapshot;
use crate::native::lyrics::{self, Lyrics};

struct FallbackClock {
    position_ms: f64,
    last_tick: Instant,
    playing: bool,
    /// 是否是 WinX 首次观察到的曲目（启动时歌曲已在播放，可尝试用歌词文件 mtime 定位）。
    allow_mtime_anchor: bool,
    mtime_anchor_applied: bool,
}

/// 抖音无 SMTC 时间轴时的进度外推时钟（锚点 + 播放中按时间推进）。
#[derive(Clone, Copy)]
struct DouyinClock {
    position_ms: u64,
    anchor_at: Instant,
    playing: bool,
}

/// 抖音进度输入来源。
pub(super) enum DouyinPosition {
    /// 没有进度来源（沿用外推时钟或从 0 开始）。
    None,
    /// 快捷抖音 WebView2 注入脚本给出的精确位置（已由调用方按消息时间平滑）。
    Exact(u64),
    /// 外部浏览器 UIA 读取到的播放条时间标签样本与扫描时刻。
    Sampled {
        position_ms: u64,
        sampled_at: Instant,
    },
}

/// 会话快照的补充信息：本地歌词、SMTC 时间轴缺失时的估算进度。
pub(super) struct MediaExtras {
    track_key: String,
    pub(super) lyrics: Option<Arc<Lyrics>>,
    pub(super) lyrics_modified: Option<SystemTime>,
    lyrics_attempts: u8,
    lyrics_last_attempt: Option<Instant>,
    netease: netease::NeteaseLyricsService,
    netease_artwork: Option<ImageData>,
    netease_accent: Option<CoverAccent>,
    next_netease_art_id: u64,
    qqmusic: qqmusic::QqLyricsService,
    kugou_cover: kugou_cover::KugouCoverService,
    kugou_artwork: Option<ImageData>,
    kugou_accent: Option<CoverAccent>,
    kugou_cover_key: String,
    kugou_cover_done: bool,
    next_kugou_art_id: u64,
    douyin: DouyinMediaService,
    douyin_key: String,
    douyin_cover_hash: Option<u64>,
    douyin_artwork: Option<ImageData>,
    douyin_accent: Option<CoverAccent>,
    next_douyin_art_id: u64,
    douyin_clock: Option<DouyinClock>,
    douyin_last_sample_at: Option<Instant>,
    fallback: Option<FallbackClock>,
}

impl MediaExtras {
    pub(super) fn new() -> Self {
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
            kugou_cover: kugou_cover::KugouCoverService::new(),
            kugou_artwork: None,
            kugou_accent: None,
            kugou_cover_key: String::new(),
            kugou_cover_done: false,
            next_kugou_art_id: 0x4B47_4D00_0000_0000,
            douyin: DouyinMediaService::new(),
            douyin_key: String::new(),
            douyin_cover_hash: None,
            douyin_artwork: None,
            douyin_accent: None,
            next_douyin_art_id: 0x4459_4D00_0000_0000,
            douyin_clock: None,
            douyin_last_sample_at: None,
            fallback: None,
        }
    }

    pub(super) fn reset(&mut self) {
        self.track_key.clear();
        self.lyrics = None;
        self.lyrics_modified = None;
        self.lyrics_attempts = 0;
        self.lyrics_last_attempt = None;
        self.netease.reset();
        self.netease_artwork = None;
        self.netease_accent = None;
        self.qqmusic.reset();
        self.kugou_cover.reset();
        self.kugou_artwork = None;
        self.kugou_accent = None;
        self.kugou_cover_key.clear();
        self.kugou_cover_done = false;
        self.douyin.reset();
        self.douyin_key.clear();
        self.douyin_cover_hash = None;
        self.douyin_artwork = None;
        self.douyin_accent = None;
        self.douyin_clock = None;
        self.douyin_last_sample_at = None;
        self.fallback = None;
    }

    /// 酷狗封面补充：优先本地专辑封面缓存（480px），未命中时后台在线搜索兜底。
    /// 结果到达后会覆盖 SMTC 的默认占位图，并同步重算封面主题色。
    pub(super) fn apply_kugou_cover(&mut self, snapshot: &mut MediaSnapshot) {
        let key = format!(
            "{}\0{}\0{}\0{}",
            snapshot.title, snapshot.artist, snapshot.album, snapshot.album_artist
        );
        if self.kugou_cover_key != key {
            self.kugou_cover_key = key.clone();
            self.kugou_artwork = None;
            self.kugou_accent = None;
            self.kugou_cover_done = false;
        }
        if !self.kugou_cover_done && self.kugou_artwork.is_none() {
            if let Some(bytes) = self.kugou_cover.sync(
                &snapshot.title,
                &snapshot.artist,
                &snapshot.album,
                &snapshot.album_artist,
                snapshot.duration_ms,
                &key,
            ) {
                self.kugou_cover_done = true;
                self.next_kugou_art_id = self.next_kugou_art_id.wrapping_add(1).max(1);
                if let Some(image) = decode_artwork_bytes(&bytes, self.next_kugou_art_id) {
                    self.kugou_accent = accent::extract_image_accent(&image);
                    self.kugou_artwork = Some(image);
                }
            }
        }
        if self.kugou_cover_done {
            if let Some(artwork) = &self.kugou_artwork {
                snapshot.artwork = Some(artwork.clone());
                snapshot.accent = self.kugou_accent;
            }
        }
    }

    /// 抖音网页端补充：标题/作者/封面/直播信息与无 SMTC 时间轴时的进度外推。
    ///
    /// - `position`：快捷窗口精确进度 / 外部浏览器 UIA 采样 / 无；
    /// - `has_timeline`：SMTC 会话自身提供了可靠时间轴时保留其进度/时长。
    pub(super) fn apply_douyin(
        &mut self,
        snapshot: &mut MediaSnapshot,
        content: &DouyinContent,
        hints: &DouyinHints,
        now: Instant,
        has_timeline: bool,
        position: DouyinPosition,
    ) {
        let key = content.key();
        if self.douyin_key != key {
            self.douyin_key = key;
            self.douyin_cover_hash = None;
            self.douyin_artwork = None;
            self.douyin_accent = None;
            self.douyin_clock = None;
            self.douyin_last_sample_at = None;
        }
        let fallback = douyin::metadata_from_hints(content, hints);
        let synced = self.douyin.sync(content, hints);
        let mut metadata = synced.metadata.unwrap_or_else(|| fallback.clone());
        if metadata.title.trim().is_empty() {
            metadata.title = fallback.title;
        }
        if metadata.author.trim().is_empty() {
            metadata.author = fallback.author;
        }
        if metadata.duration_ms == 0 {
            metadata.duration_ms = fallback.duration_ms;
        }
        if let Some(bytes) = synced.cover.as_deref() {
            let hash = artwork_fingerprint(bytes);
            if self.douyin_cover_hash != Some(hash) {
                self.next_douyin_art_id = self.next_douyin_art_id.wrapping_add(1).max(1);
                if let Some(image) = decode_artwork_bytes(bytes, self.next_douyin_art_id) {
                    self.douyin_accent = accent::extract_image_accent(&image);
                    self.douyin_artwork = Some(image);
                } else {
                    self.douyin_artwork = None;
                    self.douyin_accent = None;
                }
                self.douyin_cover_hash = Some(hash);
            }
        }
        if let Some(artwork) = &self.douyin_artwork {
            snapshot.artwork = Some(artwork.clone());
            snapshot.accent = self.douyin_accent;
        }
        if !metadata.title.trim().is_empty() {
            snapshot.title = metadata.title.clone();
        }
        let artist = metadata.artist_line();
        if !artist.is_empty() {
            snapshot.artist = artist;
        }
        snapshot.album = if metadata.live {
            "抖音直播".to_string()
        } else {
            "抖音".to_string()
        };
        snapshot.lyrics = None;
        snapshot.lyric_position_offset_ms = 0;
        snapshot.is_live = metadata.live;
        snapshot.live_label = metadata.live_label();
        if metadata.live {
            snapshot.duration_ms = 0;
            snapshot.position_ms = 0;
            snapshot.can_seek = false;
            snapshot.can_prev = false;
            snapshot.can_next = false;
            self.douyin_clock = None;
            self.douyin_last_sample_at = None;
            return;
        }
        let base_can_seek = snapshot.can_seek;
        snapshot.can_prev = false;
        snapshot.can_next = false;
        if has_timeline {
            if snapshot.duration_ms == 0 && metadata.duration_ms > 0 {
                snapshot.duration_ms = metadata.duration_ms;
            }
            snapshot.can_seek = base_can_seek && snapshot.duration_ms > 0;
            self.douyin_clock = None;
            self.douyin_last_sample_at = None;
            return;
        }
        let duration_ms = metadata.duration_ms.max(hints.duration_ms.unwrap_or(0));
        let playing = snapshot.playing;
        let previous_playing = self
            .douyin_clock
            .map(|clock| clock.playing)
            .unwrap_or(playing);
        let mut position_ms = match self.douyin_clock {
            Some(clock) if clock.playing => clock
                .position_ms
                .saturating_add(now.saturating_duration_since(clock.anchor_at).as_millis() as u64),
            Some(clock) => clock.position_ms,
            None => 0,
        };
        let exact_position = matches!(position, DouyinPosition::Exact(_));
        match position {
            DouyinPosition::None => {}
            DouyinPosition::Exact(exact) => {
                position_ms = exact;
            }
            DouyinPosition::Sampled {
                position_ms: sampled,
                sampled_at,
            } => {
                let is_new_sample = self
                    .douyin_last_sample_at
                    .is_none_or(|last| sampled_at > last);
                if is_new_sample {
                    let latency = now
                        .saturating_duration_since(sampled_at)
                        .as_millis()
                        .min(2000) as u64;
                    let adjusted = if playing {
                        sampled.saturating_add(latency)
                    } else {
                        sampled
                    };
                    if !playing || !previous_playing || position_ms.abs_diff(adjusted) > 1500 {
                        position_ms = adjusted;
                    }
                    self.douyin_last_sample_at = Some(sampled_at);
                }
            }
        }
        if duration_ms > 0 {
            position_ms = position_ms.min(duration_ms);
        }
        snapshot.duration_ms = duration_ms;
        snapshot.position_ms = position_ms;
        snapshot.can_seek = duration_ms > 0 && (base_can_seek || exact_position);
        self.douyin_clock = Some(DouyinClock {
            position_ms,
            anchor_at: now,
            playing,
        });
    }

    pub(super) fn poll_netease_playback(&mut self) -> Option<NeteasePlayback> {
        self.netease.poll_playback()
    }

    pub(super) fn send_netease_hotkey(&self, action: NeteaseHotkeyAction) -> bool {
        self.netease.send_hotkey(action)
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub(super) fn apply(&mut self, snapshot: &mut MediaSnapshot, has_timeline: bool, now: Instant) {
        self.apply_source(snapshot, has_timeline, now, false, false, false);
    }

    pub(super) fn apply_source(
        &mut self,
        snapshot: &mut MediaSnapshot,
        has_timeline: bool,
        now: Instant,
        is_netease: bool,
        is_qqmusic: bool,
        is_douyin: bool,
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
            self.kugou_artwork = None;
            self.kugou_accent = None;
            self.kugou_cover_key.clear();
            self.kugou_cover_done = false;
            self.fallback = None;
        }
        if is_douyin {
            // 抖音网页视频/直播没有同步歌词，也没有播放器时间轴；进度与时长由抖音适配器补全。
            self.lyrics = None;
            snapshot.lyrics = None;
            snapshot.lyric_position_offset_ms = 0;
            self.fallback = None;
            return;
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
            let clock = self.fallback.get_or_insert(FallbackClock {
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
        let clock = self.fallback.get_or_insert(FallbackClock {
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
