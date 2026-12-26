//! 媒体封面解码、缩略图内容指纹刷新与来源应用图标缓存。

use std::time::{Duration, Instant};

use windows::Media::Control::GlobalSystemMediaTransportControlsSessionMediaProperties;
use windows::Storage::Streams::DataReader;
use winx_ui::gfx::ImageData;

use super::accent::{self, CoverAccent};
use super::app_icon;
use super::image_decode;

pub(super) const ARTWORK_SIZE: u32 = 160;
/// 封面缺失/解码失败后的重试间隔：1s 起步指数退避到 4s，不再对单曲永久放弃。
const ARTWORK_RETRY_MIN: Duration = Duration::from_millis(1000);
const ARTWORK_RETRY_MAX: Duration = Duration::from_millis(4000);
/// 封面加载成功后继续检测缩略图内容变化：前 30s 高频检查（捕捉酷狗先给默认占位图、
/// 随后才替换为真实封面的情况），之后低频检查。
const ARTWORK_REFRESH_FAST_WINDOW: Duration = Duration::from_secs(30);
const ARTWORK_REFRESH_FAST_INTERVAL: Duration = Duration::from_millis(1500);
const ARTWORK_REFRESH_SLOW_INTERVAL: Duration = Duration::from_secs(10);
/// 单张 SMTC 缩略图允许读取的最大字节数。
const MAX_ARTWORK_BYTES: usize = 16 * 1024 * 1024;
/// 与展开态封面容器 16/58 的圆角比例一致，在 CPU 侧一次性做抗锯齿圆角裁剪，
/// 绘制时无需 D2D 几何遮罩层。
pub(super) const ARTWORK_CORNER_RATIO: f32 = 16.0 / 58.0;

#[derive(Default)]
pub(super) struct ArtworkCache {
    track_key: String,
    artwork: Option<ImageData>,
    accent: Option<CoverAccent>,
    /// 上次成功解码的缩略图原始字节指纹，用于跳过重复解码并发现延迟更新。
    thumbnail_hash: Option<u64>,
    attempts: u8,
    last_attempt: Option<Instant>,
    first_seen: Option<Instant>,
    next_id: u64,
}

impl ArtworkCache {
    pub(super) fn resolve(
        &mut self,
        properties: &GlobalSystemMediaTransportControlsSessionMediaProperties,
        track_key: &str,
    ) -> (Option<ImageData>, Option<CoverAccent>) {
        let now = Instant::now();
        if self.track_key != track_key {
            self.track_key.clear();
            self.track_key.push_str(track_key);
            self.artwork = None;
            self.accent = None;
            self.thumbnail_hash = None;
            self.attempts = 0;
            self.last_attempt = None;
            self.first_seen = Some(now);
        }
        let first_seen = *self.first_seen.get_or_insert(now);
        let interval = if self.artwork.is_some() {
            if now.saturating_duration_since(first_seen) <= ARTWORK_REFRESH_FAST_WINDOW {
                ARTWORK_REFRESH_FAST_INTERVAL
            } else {
                ARTWORK_REFRESH_SLOW_INTERVAL
            }
        } else {
            artwork_retry_delay(self.attempts)
        };
        if self
            .last_attempt
            .is_some_and(|last| now.saturating_duration_since(last) < interval)
        {
            return (self.artwork.clone(), self.accent);
        }
        self.last_attempt = Some(now);
        let Some(bytes) = load_artwork_bytes(properties) else {
            if self.artwork.is_none() {
                self.attempts = self.attempts.saturating_add(1);
            }
            return (self.artwork.clone(), self.accent);
        };
        let hash = artwork_fingerprint(&bytes);
        if self.thumbnail_hash == Some(hash) {
            // 缩略图内容未变化（例如仍是占位图）：保持现有展示，继续低频检查后续更新。
            if self.artwork.is_some() {
                self.attempts = 0;
            }
            return (self.artwork.clone(), self.accent);
        }
        self.next_id = self.next_id.wrapping_add(1).max(1);
        match decode_artwork_bytes(&bytes, self.next_id) {
            Some(artwork) => {
                self.accent = accent::extract_image_accent(&artwork);
                self.artwork = Some(artwork.clone());
                self.thumbnail_hash = Some(hash);
                self.attempts = 0;
                (Some(artwork), self.accent)
            }
            None => {
                if self.artwork.is_none() {
                    self.attempts = self.attempts.saturating_add(1);
                }
                (self.artwork.clone(), self.accent)
            }
        }
    }
}

pub(super) fn artwork_retry_delay(attempts: u8) -> Duration {
    let millis = ARTWORK_RETRY_MIN.as_millis() as u64 * (1u64 << attempts.min(3) as u32);
    Duration::from_millis(millis.min(ARTWORK_RETRY_MAX.as_millis() as u64))
}

pub(super) fn artwork_fingerprint(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &byte in bytes {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

/// 读取 SMTC 缩略图原始字节；空流、读取失败或异常大图返回 `None`。
fn load_artwork_bytes(
    properties: &GlobalSystemMediaTransportControlsSessionMediaProperties,
) -> Option<Vec<u8>> {
    let thumbnail = properties.Thumbnail().ok()?;
    let stream = thumbnail.OpenReadAsync().ok()?.join().ok()?;
    let size = stream.Size().ok()? as usize;
    if size == 0 || size > MAX_ARTWORK_BYTES {
        return None;
    }
    let reader = DataReader::CreateDataReader(&stream.GetInputStreamAt(0).ok()?).ok()?;
    let loaded = reader.LoadAsync(size as u32).ok()?.join().ok()? as usize;
    if loaded == 0 || loaded > MAX_ARTWORK_BYTES {
        return None;
    }
    let mut bytes = vec![0u8; loaded];
    reader.ReadBytes(&mut bytes).ok()?;
    Some(bytes)
}

#[derive(Default)]
pub(super) struct AppIconCache {
    key: String,
    icon: Option<ImageData>,
    accent: Option<CoverAccent>,
    next_id: u64,
}

impl AppIconCache {
    pub(super) fn resolve(
        &mut self,
        aumid: Option<&str>,
    ) -> (Option<ImageData>, Option<CoverAccent>) {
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

pub(super) fn decode_artwork_bytes(bytes: &[u8], id: u64) -> Option<ImageData> {
    image_decode::decode_image_bytes(bytes, id, ARTWORK_SIZE, ARTWORK_CORNER_RATIO)
}
