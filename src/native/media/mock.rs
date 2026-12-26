//! 控制台/预览用模拟媒体源与内存音量状态（不依赖真实 SMTC 会话）。

use std::sync::Arc;
use std::time::Instant;

use winx_ui::gfx::ImageData;

use super::accent::{self, CoverAccent};
use super::artwork::{ARTWORK_CORNER_RATIO, ARTWORK_SIZE};
use super::volume::stepped_percent;
use super::{MediaCommand, MediaSnapshot};
use crate::native::lyrics::{self, Lyrics};
use crate::native::VolumeState;

pub(super) fn mock_volume_default() -> VolumeState {
    VolumeState {
        available: true,
        percent: 64,
        muted: false,
    }
}

/// 模拟媒体源的内存音量状态（用于无真实媒体会话时调试界面/控制台，不改动真实应用音量）。
pub(super) fn apply_mock_volume(state: &mut VolumeState, command: MediaCommand) {
    if !state.available {
        *state = mock_volume_default();
    }
    match command {
        MediaCommand::SetVolume(percent) => {
            state.percent = percent.min(100);
            if state.percent > 0 {
                state.muted = false;
            }
        }
        MediaCommand::VolumeStep(delta) => {
            state.percent = stepped_percent(state.percent, delta);
            if state.percent > 0 {
                state.muted = false;
            }
        }
        MediaCommand::ToggleMute => state.muted = !state.muted,
        _ => {}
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
pub(super) struct MockMedia {
    pub(super) enabled: bool,
    track: usize,
    playing: bool,
    position_ms: u64,
    pub(super) last_tick: Instant,
    artwork: Option<ImageData>,
    lyrics: Option<Arc<Lyrics>>,
    accent: Option<CoverAccent>,
    next_art_id: u64,
}

impl MockMedia {
    pub(super) fn new() -> Self {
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

    pub(super) fn set_enabled(&mut self, enabled: bool) {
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

    pub(super) fn apply(&mut self, command: MediaCommand, now: Instant) {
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
            // 音量命令由工作线程按当前播放应用/模拟状态处理，不经过模拟媒体状态机。
            MediaCommand::SetVolume(_) | MediaCommand::VolumeStep(_) | MediaCommand::ToggleMute => {
            }
        }
        self.last_tick = now;
    }

    pub(super) fn snapshot(&mut self, now: Instant) -> MediaSnapshot {
        self.advance(now);
        let track = self.current_track();
        MediaSnapshot {
            active: true,
            title: track.title.to_string(),
            artist: track.artist.to_string(),
            album: String::new(),
            album_artist: String::new(),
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
            volume_available: false,
            volume_percent: 0,
            volume_muted: false,
            lyric_position_offset_ms: 0,
            is_live: false,
            live_label: String::new(),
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
    let mut image = ImageData::new(id, size, size, Arc::from(pixels));
    image.round_corners(ARTWORK_CORNER_RATIO);
    image
}
