//! 抖音网页端适配：从浏览器 SMTC 会话 + 页面信息中识别抖音视频/直播间，
//! 补充标题、作者、封面与直播信息（主播、在线人数、直播状态）。
//!
//! 两条只读来源：
//! 1. 外部浏览器（Edge/Chrome 等）播放抖音时，SMTC 只给出通用标题「抖音-记录美好生活」与
//!    空时间轴；这里通过 UI Automation 被动读取浏览器窗口的页面地址/标题、当前可见视频的
//!    `aweme_id` 与播放时间标签，再后台抓取抖音分享页/直播页 SSR 元数据与封面；
//! 2. WinX 自带的快捷抖音 WebView2 窗口会注入脚本，实时回报当前视频/直播间 URL、
//!    `aweme_id`、DOM 提示、播放状态与进度，元数据同样由后台服务抓取补全。
//!
//! 所有网络抓取都在独立后台线程执行，失败时回退到页面标题/DOM 提示并自动重试，
//! 不阻塞媒体轮询或 UI 线程。

use std::collections::HashMap;
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use serde_json::Value;

pub(crate) mod browser;
pub(crate) mod parse;
pub(crate) mod service;
#[cfg(test)]
mod tests;

use parse::classify_content;

/// 抖音网页端可识别的媒体内容类型。
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum DouyinContent {
    Live {
        web_rid: String,
    },
    Video {
        aweme_id: String,
    },
    /// 没有可抓取的视频/直播 ID（例如推荐流中的直播卡片、无话题视频）：直接展示页面提示。
    Page {
        key: String,
        live: bool,
    },
}

impl DouyinContent {
    pub(crate) fn key(&self) -> String {
        match self {
            Self::Live { web_rid } => format!("douyin:live:{web_rid}"),
            Self::Video { aweme_id } => format!("douyin:video:{aweme_id}"),
            Self::Page { key, .. } => key.clone(),
        }
    }

    pub(crate) fn is_live(&self) -> bool {
        match self {
            Self::Live { .. } => true,
            Self::Video { .. } => false,
            Self::Page { live, .. } => *live,
        }
    }
}

/// 页面层（UIA 或 WebView2 注入脚本）提供的低置信度提示；网络元数据到达前先用它展示。
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct DouyinHints {
    pub url: String,
    pub document_title: String,
    pub aweme_id: Option<String>,
    pub author: Option<String>,
    pub title: Option<String>,
    pub cover_url: Option<String>,
    pub position_ms: Option<u64>,
    pub duration_ms: Option<u64>,
    pub live_viewers: Option<String>,
    pub live_status: Option<String>,
    /// 作者主页 sec_uid（由页面作者链接/UIA 或注入脚本解析），用于公开头像兜底封面。
    pub author_sec_uid: Option<String>,
}

/// 抓取/解析得到的抖音媒体元数据。
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct DouyinMetadata {
    pub title: String,
    pub author: String,
    pub cover_url: Option<String>,
    pub duration_ms: u64,
    pub live: bool,
    pub live_status: Option<String>,
    pub live_viewers: Option<String>,
    pub aweme_id: Option<String>,
    pub web_rid: Option<String>,
}

impl DouyinMetadata {
    /// 灵动岛副标题（歌手位置）文案。
    pub(crate) fn artist_line(&self) -> String {
        let author = self.author.trim();
        if self.live {
            let ended = self.live_status.as_deref() == Some("直播已结束");
            let viewers = self
                .live_viewers
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty());
            if ended {
                return if author.is_empty() {
                    "直播已结束".to_string()
                } else {
                    format!("{author} · 直播已结束")
                };
            }
            return match (author.is_empty(), viewers) {
                (false, Some(viewers)) => format!("{author} · {viewers}人观看"),
                (false, None) => author.to_string(),
                (true, Some(viewers)) => format!("{viewers}人观看"),
                (true, None) => "抖音直播".to_string(),
            };
        }
        if author.is_empty() {
            "抖音".to_string()
        } else if author.starts_with('@') {
            author.to_string()
        } else {
            format!("@{author}")
        }
    }

    /// 直播态替代进度条的徽标文案（直播中 · 8人观看 / 直播已结束）。
    pub(crate) fn live_label(&self) -> String {
        if !self.live {
            return String::new();
        }
        let status = self.live_status.as_deref().unwrap_or("直播中");
        let viewers = self
            .live_viewers
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty());
        if status == "直播中" {
            if let Some(viewers) = viewers {
                return format!("直播中 · {viewers}人观看");
            }
        }
        status.to_string()
    }
}

/// 快捷抖音 WebView2 注入脚本回报的页面状态（窗口线程写入，媒体线程读取）。
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct DouyinBridgeState {
    pub url: String,
    pub document_title: String,
    pub aweme_id: Option<String>,
    pub author: Option<String>,
    pub title: Option<String>,
    pub cover_url: Option<String>,
    pub playing: bool,
    pub position_ms: u64,
    pub duration_ms: u64,
    pub live: bool,
    pub live_viewers: Option<String>,
    pub author_sec_uid: Option<String>,
    pub received_at: Instant,
}

impl DouyinBridgeState {
    /// 解析注入脚本通过 `window.chrome.webview.postMessage` 发回的状态对象。
    pub(crate) fn from_json(value: &Value) -> Option<Self> {
        if value.get("source").and_then(Value::as_str) != Some("winx-douyin") {
            return None;
        }
        let url = clean_string(value.get("url").and_then(Value::as_str));
        if url.is_empty() {
            return None;
        }
        let document_title = clean_string(value.get("title").and_then(Value::as_str));
        let aweme_id = clean_string(value.get("awemeId").and_then(Value::as_str));
        let author = clean_string(value.get("author").and_then(Value::as_str));
        let title = clean_string(value.get("desc").and_then(Value::as_str));
        let cover_url = clean_string(value.get("cover").and_then(Value::as_str));
        let live_viewers = clean_string(value.get("liveViewers").and_then(Value::as_str));
        let author_sec_uid = clean_string(value.get("authorSecUid").and_then(Value::as_str));
        let playing = value
            .get("playing")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let position_ms = value
            .get("positionMs")
            .and_then(Value::as_f64)
            .filter(|value| value.is_finite() && *value >= 0.0)
            .map(|value| value.round() as u64)
            .unwrap_or(0);
        let duration_ms = value
            .get("durationMs")
            .and_then(Value::as_f64)
            .filter(|value| value.is_finite() && *value >= 0.0)
            .map(|value| value.round() as u64)
            .unwrap_or(0);
        Some(Self {
            url,
            document_title,
            aweme_id: (!aweme_id.is_empty()).then_some(aweme_id),
            author: (!author.is_empty()).then_some(author),
            title: (!title.is_empty()).then_some(title),
            cover_url: (!cover_url.is_empty()).then_some(cover_url),
            playing,
            position_ms,
            duration_ms,
            live: value.get("live").and_then(Value::as_bool).unwrap_or(false),
            live_viewers: (!live_viewers.is_empty()).then_some(live_viewers),
            author_sec_uid: (!author_sec_uid.is_empty()).then_some(author_sec_uid),
            received_at: Instant::now(),
        })
    }

    pub(crate) fn hints(&self) -> DouyinHints {
        DouyinHints {
            url: self.url.clone(),
            document_title: self.document_title.clone(),
            aweme_id: self.aweme_id.clone(),
            author: self.author.clone(),
            title: self.title.clone(),
            cover_url: self.cover_url.clone(),
            position_ms: Some(self.position_ms),
            duration_ms: (self.duration_ms > 0).then_some(self.duration_ms),
            live_viewers: self.live_viewers.clone(),
            live_status: if self.live {
                Some("直播中".to_string())
            } else {
                None
            },
            author_sec_uid: self.author_sec_uid.clone(),
        }
    }

    /// 根据当前网页内容分类；非抖音页面或没有可识别内容时返回 `None`。
    pub(crate) fn content(&self) -> Option<DouyinContent> {
        if let Some(content) = classify_content(&self.url, self.aweme_id.as_deref()) {
            return Some(content);
        }
        page_hint_content(
            &self.url,
            &self.document_title,
            self.title.as_deref(),
            self.author.as_deref(),
            self.live,
            self.live_viewers.as_deref(),
        )
    }
}

fn clean_string(raw: Option<&str>) -> String {
    raw.unwrap_or("")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .trim()
        .to_string()
}

/// 抖音页面没有明确视频/直播 ID 时，用可见提示构造 [`DouyinContent::Page`]。
pub(crate) fn page_hint_content(
    url: &str,
    document_title: &str,
    title: Option<&str>,
    author: Option<&str>,
    live: bool,
    live_viewers: Option<&str>,
) -> Option<DouyinContent> {
    if !parse::is_douyin_url(url) {
        return None;
    }
    let title = title.map(str::trim).filter(|value| !value.is_empty());
    let author = author.map(str::trim).filter(|value| !value.is_empty());
    let doc_title = document_title.trim();
    let live_doc = parse::parse_live_doc_title(doc_title).is_some();
    if title.is_none() && author.is_none() && !live && live_viewers.is_none() && !live_doc {
        return None;
    }
    let is_live = live || live_viewers.is_some() || live_doc || url.contains("/live/");
    let key = format!(
        "douyin:page:{}|{}|{}|{}",
        url,
        author.unwrap_or(""),
        title.unwrap_or(""),
        if is_live { "live" } else { "video" }
    );
    Some(DouyinContent::Page { key, live: is_live })
}

/// 由页面提示合成兜底元数据（网络抓取完成前或抓取失败时使用）。
pub(crate) fn metadata_from_hints(content: &DouyinContent, hints: &DouyinHints) -> DouyinMetadata {
    let mut metadata = DouyinMetadata::default();
    let doc_title = hints.document_title.trim();
    match content {
        DouyinContent::Page { live, .. } => {
            let is_live = *live
                || hints.live_status.as_deref() == Some("直播中")
                || hints.live_viewers.is_some()
                || parse::parse_live_doc_title(doc_title).is_some();
            metadata.live = is_live;
            metadata.live_viewers = hints.live_viewers.clone();
            metadata.cover_url = hints.cover_url.clone();
            metadata.duration_ms = hints.duration_ms.unwrap_or(0);
            if is_live {
                metadata.live_status = Some(
                    hints
                        .live_status
                        .clone()
                        .unwrap_or_else(|| "直播中".to_string()),
                );
                let parsed = parse::parse_live_doc_title(doc_title);
                metadata.author = hints
                    .author
                    .clone()
                    .or_else(|| parsed.as_ref().map(|(author, _)| author.clone()))
                    .unwrap_or_default();
                metadata.title = hints
                    .title
                    .clone()
                    .or_else(|| parsed.as_ref().map(|(_, title)| title.clone()))
                    .unwrap_or_else(|| {
                        if metadata.author.is_empty() {
                            "抖音直播".to_string()
                        } else {
                            format!("{}的直播间", metadata.author)
                        }
                    });
            } else {
                metadata.author = hints.author.clone().unwrap_or_default();
                metadata.title = hints
                    .title
                    .clone()
                    .or_else(|| {
                        if !doc_title.is_empty() && !parse::is_generic_douyin_title(doc_title) {
                            Some(doc_title.trim_end_matches(" - 抖音").trim().to_string())
                        } else {
                            None
                        }
                    })
                    .filter(|title| !title.is_empty())
                    .unwrap_or_else(|| "抖音视频".to_string());
            }
        }
        DouyinContent::Live { web_rid } => {
            metadata.live = true;
            metadata.web_rid = Some(web_rid.clone());
            metadata.live_status = hints
                .live_status
                .clone()
                .or_else(|| Some("直播中".to_string()));
            metadata.live_viewers = hints.live_viewers.clone();
            metadata.cover_url = hints.cover_url.clone();
            let parsed_title = parse::parse_live_doc_title(doc_title);
            metadata.author = hints
                .author
                .clone()
                .or_else(|| parsed_title.as_ref().map(|(author, _)| author.clone()))
                .unwrap_or_default();
            metadata.title = hints
                .title
                .clone()
                .or_else(|| parsed_title.as_ref().map(|(_, title)| title.clone()))
                .unwrap_or_else(|| {
                    if metadata.author.is_empty() {
                        "抖音直播".to_string()
                    } else {
                        format!("{}的直播间", metadata.author)
                    }
                });
        }
        DouyinContent::Video { aweme_id } => {
            metadata.aweme_id = Some(aweme_id.clone());
            metadata.author = hints.author.clone().unwrap_or_default();
            metadata.title = hints
                .title
                .clone()
                .or_else(|| {
                    let title = hints.document_title.trim();
                    if title.is_empty() || parse::is_generic_douyin_title(title) {
                        None
                    } else {
                        Some(title.trim_end_matches(" - 抖音").trim().to_string())
                    }
                })
                .filter(|title| !title.is_empty())
                .unwrap_or_else(|| "抖音视频".to_string());
            metadata.cover_url = hints.cover_url.clone();
            metadata.duration_ms = hints.duration_ms.unwrap_or(0);
        }
    }
    metadata
}

/// 补齐抓取元数据里缺失的字段（例如分享页缺作者/封面时用 DOM 提示兜底）。
pub(crate) fn merge_metadata_hints(metadata: &mut DouyinMetadata, hints: &DouyinHints) {
    if metadata.title.trim().is_empty() {
        metadata.title = hints.title.clone().unwrap_or_default();
    }
    if metadata.author.trim().is_empty() {
        metadata.author = hints.author.clone().unwrap_or_default();
    }
    if metadata.cover_url.is_none() {
        metadata.cover_url = hints.cover_url.clone();
    }
    if metadata.duration_ms == 0 {
        metadata.duration_ms = hints.duration_ms.unwrap_or(0);
    }
}

/// 抖音封面/页面下载与元数据缓存服务。
///
/// 每个内容 key（直播 web_rid / 视频 aweme_id）独立后台抓取：
/// - 视频元数据缓存 10 分钟；直播元数据每 15 秒刷新一次以更新在线人数/开播状态；
/// - 失败按 3s→8s→20s 退避重试，不永久放弃；
/// - 封面字节单独缓存，直播封面 URL 仅签名变化时复用旧图，避免每次刷新都重新下载。
pub(crate) struct DouyinMediaService {
    tx: Sender<FetchResult>,
    rx: Receiver<FetchResult>,
    pending: HashMap<String, Instant>,
    cache: HashMap<String, CacheEntry>,
    failed: HashMap<String, FailedEntry>,
}

struct CacheEntry {
    metadata: DouyinMetadata,
    cover: Option<Arc<[u8]>>,
    cover_source_url: Option<String>,
    fetched_at: Instant,
    cover_fetched_at: Option<Instant>,
    /// 封面下载失败次数（用于封面单独重试退避）。
    cover_attempts: u8,
}

struct FailedEntry {
    at: Instant,
    attempts: u8,
}

struct FetchResult {
    key: String,
    metadata: Option<DouyinMetadata>,
    cover: Option<Arc<[u8]>>,
    cover_source_url: Option<String>,
    cover_attempted: bool,
    cover_succeeded: bool,
    finished_at: Instant,
}

const VIDEO_REFRESH_INTERVAL: Duration = Duration::from_secs(10 * 60);
const LIVE_REFRESH_INTERVAL: Duration = Duration::from_secs(15);
const COVER_RETRY_BASE: Duration = Duration::from_secs(3);
const MAX_CACHE_ENTRIES: usize = 48;

/// 服务当前可用的抓取结果。
pub(crate) struct DouyinSynced {
    pub metadata: Option<DouyinMetadata>,
    pub cover: Option<Arc<[u8]>>,
}

impl DouyinMediaService {
    pub(crate) fn new() -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            tx,
            rx,
            pending: HashMap::new(),
            cache: HashMap::new(),
            failed: HashMap::new(),
        }
    }

    pub(crate) fn reset(&mut self) {
        self.pending.clear();
        self.failed.clear();
        self.cache.clear();
        while self.rx.try_recv().is_ok() {}
    }

    pub(crate) fn sync(&mut self, content: &DouyinContent, hints: &DouyinHints) -> DouyinSynced {
        let now = Instant::now();
        self.drain(now);
        if let DouyinContent::Page { .. } = content {
            // 页面提示型内容没有可抓取 ID，元数据直接来自 hints；封面优先使用页面提示
            // （快捷窗口的 video poster / og:image），否则用作者 sec_uid 拉取公开头像作为兜底。
            let cover_url_hint = hints
                .cover_url
                .as_deref()
                .map(str::trim)
                .filter(|url| url.starts_with("http://") || url.starts_with("https://"))
                .map(str::to_string);
            let author_sec_uid = hints
                .author_sec_uid
                .as_deref()
                .map(str::trim)
                .filter(|sec_uid| {
                    sec_uid.len() >= 16
                        && sec_uid.bytes().all(|byte| {
                            byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-'
                        })
                })
                .map(str::to_string);
            let (source_identity, cover_url_hint, author_sec_uid) =
                if let Some(cover_url) = cover_url_hint {
                    (
                        cover_identity(&cover_url).to_string(),
                        Some(cover_url),
                        None,
                    )
                } else if let Some(sec_uid) = author_sec_uid {
                    (format!("profile:{sec_uid}"), None, Some(sec_uid))
                } else {
                    return DouyinSynced {
                        metadata: None,
                        cover: None,
                    };
                };
            let key = content.key();
            let (cover, need_spawn) = match self.cache.get(&key) {
                Some(entry) => {
                    let same_source = entry
                        .cover_source_url
                        .as_deref()
                        .is_some_and(|url| cover_identity(url) == source_identity);
                    if same_source {
                        let retry_due = entry.cover.is_none()
                            && entry.cover_fetched_at.is_none_or(|at| {
                                now.saturating_duration_since(at)
                                    >= cover_retry_delay(entry.cover_attempts)
                            });
                        (entry.cover.clone(), retry_due)
                    } else {
                        (None, true)
                    }
                }
                None => (None, true),
            };
            if need_spawn && self.can_spawn(&key, now) {
                if let Some(cover_url) = cover_url_hint {
                    self.spawn_hint_cover(key.clone(), cover_url, now);
                } else if let Some(sec_uid) = author_sec_uid {
                    self.spawn_profile_cover(key.clone(), sec_uid, now);
                }
            }
            return DouyinSynced {
                metadata: None,
                cover,
            };
        }
        let key = content.key();
        if self.cache.contains_key(&key) {
            let refresh_interval = if content.is_live() {
                LIVE_REFRESH_INTERVAL
            } else {
                VIDEO_REFRESH_INTERVAL
            };
            let (entry_metadata, cover, need_spawn, cached_cover_url) = {
                let entry = self.cache.get(&key).expect("cache entry checked");
                let metadata_stale =
                    now.saturating_duration_since(entry.fetched_at) >= refresh_interval;
                let cover_stale = entry.cover.is_none()
                    && entry.metadata.cover_url.is_some()
                    && entry.cover_fetched_at.is_none_or(|at| {
                        now.saturating_duration_since(at) >= cover_retry_delay(entry.cover_attempts)
                    });
                let cached_cover_url = entry
                    .cover
                    .as_ref()
                    .and_then(|_| entry.cover_source_url.clone());
                (
                    entry.metadata.clone(),
                    entry.cover.clone(),
                    metadata_stale || cover_stale,
                    cached_cover_url,
                )
            };
            if need_spawn && self.can_spawn(&key, now) {
                self.spawn_fetch(content, hints, key.clone(), now, cached_cover_url);
            }
            let mut metadata = entry_metadata;
            merge_metadata_hints(&mut metadata, hints);
            return DouyinSynced {
                metadata: Some(metadata),
                cover,
            };
        }
        if self.can_spawn(&key, now) {
            self.spawn_fetch(content, hints, key.clone(), now, None);
        }
        DouyinSynced {
            metadata: None,
            cover: None,
        }
    }

    fn can_spawn(&self, key: &str, now: Instant) -> bool {
        if self.pending.contains_key(key) {
            return false;
        }
        !self.failed.get(key).is_some_and(|failed| {
            now.saturating_duration_since(failed.at) < failure_retry_delay(failed.attempts)
        })
    }

    fn drain(&mut self, now: Instant) {
        loop {
            match self.rx.try_recv() {
                Ok(result) => {
                    self.pending.remove(&result.key);
                    let Some(metadata) = result.metadata else {
                        let entry = self.failed.entry(result.key).or_insert(FailedEntry {
                            at: now,
                            attempts: 0,
                        });
                        entry.at = now;
                        entry.attempts = entry.attempts.saturating_add(1);
                        continue;
                    };
                    self.failed.remove(&result.key);
                    let existing = self.cache.get(&result.key);
                    // 封面 URL 去掉签名查询串后相同则复用旧封面，避免直播刷新反复下载。
                    let same_cover_source = existing.is_some_and(|entry| {
                        match (
                            entry.cover_source_url.as_deref(),
                            result.cover_source_url.as_deref(),
                        ) {
                            (Some(old), Some(new)) => cover_identity(old) == cover_identity(new),
                            _ => false,
                        }
                    });
                    let reused_cover = same_cover_source
                        .then(|| existing.and_then(|entry| entry.cover.clone()))
                        .flatten();
                    let cover_attempts = if result.cover.is_some()
                        || reused_cover.is_some()
                        || !result.cover_attempted
                    {
                        0
                    } else {
                        existing
                            .map(|entry| entry.cover_attempts.saturating_add(1))
                            .unwrap_or(1)
                    };
                    let cover = result.cover.or(reused_cover);
                    let cover_source_url = result
                        .cover_source_url
                        .or_else(|| existing.and_then(|entry| entry.cover_source_url.clone()));
                    let cover_fetched_at =
                        if result.cover_succeeded || cover.is_some() || result.cover_attempted {
                            Some(now)
                        } else {
                            existing.and_then(|entry| entry.cover_fetched_at)
                        };
                    self.cache.insert(
                        result.key,
                        CacheEntry {
                            metadata,
                            cover,
                            cover_source_url,
                            fetched_at: result.finished_at,
                            cover_fetched_at,
                            cover_attempts,
                        },
                    );
                    if self.cache.len() > MAX_CACHE_ENTRIES {
                        self.evict_oldest();
                    }
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => break,
            }
        }
    }

    fn evict_oldest(&mut self) {
        let mut oldest: Option<(String, Instant)> = None;
        for (key, entry) in &self.cache {
            let at = entry.fetched_at;
            if oldest.as_ref().is_none_or(|(_, old)| at < *old) {
                oldest = Some((key.clone(), at));
            }
        }
        if let Some((key, _)) = oldest {
            self.cache.remove(&key);
        }
    }

    fn spawn_hint_cover(&mut self, key: String, cover_url: String, now: Instant) {
        if self.pending.contains_key(&key) {
            return;
        }
        let tx = self.tx.clone();
        let key_for_thread = key.clone();
        let key_for_error = key.clone();
        self.pending.insert(key, now);
        let spawned = thread::Builder::new()
            .name("winx-douyin-cover".to_string())
            .spawn(move || {
                let result = service::fetch_hint_cover(&key_for_thread, &cover_url);
                let _ = tx.send(result);
            });
        if spawned.is_err() {
            self.pending.remove(&key_for_error);
            self.failed.insert(
                key_for_error,
                FailedEntry {
                    at: now,
                    attempts: 1,
                },
            );
        }
    }

    fn spawn_profile_cover(&mut self, key: String, sec_uid: String, now: Instant) {
        if self.pending.contains_key(&key) {
            return;
        }
        let tx = self.tx.clone();
        let key_for_thread = key.clone();
        let key_for_error = key.clone();
        self.pending.insert(key, now);
        let spawned = thread::Builder::new()
            .name("winx-douyin-profile".to_string())
            .spawn(move || {
                let result = service::fetch_profile_cover(&key_for_thread, &sec_uid);
                let _ = tx.send(result);
            });
        if spawned.is_err() {
            self.pending.remove(&key_for_error);
            self.failed.insert(
                key_for_error,
                FailedEntry {
                    at: now,
                    attempts: 1,
                },
            );
        }
    }

    fn spawn_fetch(
        &mut self,
        content: &DouyinContent,
        hints: &DouyinHints,
        key: String,
        now: Instant,
        cached_cover_url: Option<String>,
    ) {
        if self.pending.contains_key(&key) {
            return;
        }
        let tx = self.tx.clone();
        let content_owned = content.clone();
        let hints_owned = hints.clone();
        let key_for_thread = key.clone();
        self.pending.insert(key, now);
        let spawned = thread::Builder::new()
            .name("winx-douyin-fetch".to_string())
            .spawn(move || {
                let result = service::fetch_payload(
                    &key_for_thread,
                    &content_owned,
                    &hints_owned,
                    cached_cover_url.as_deref(),
                );
                let _ = tx.send(result);
            });
        if spawned.is_err() {
            self.pending.remove(&content.key());
            self.failed.insert(
                content.key(),
                FailedEntry {
                    at: now,
                    attempts: 1,
                },
            );
        }
    }
}

impl Default for DouyinMediaService {
    fn default() -> Self {
        Self::new()
    }
}

fn failure_retry_delay(attempts: u8) -> Duration {
    match attempts {
        0 => Duration::from_secs(2),
        1 => Duration::from_secs(3),
        2 => Duration::from_secs(8),
        _ => Duration::from_secs(20),
    }
}

fn cover_retry_delay(attempts: u8) -> Duration {
    let factor = 1u64 << attempts.min(3) as u32;
    Duration::from_millis((COVER_RETRY_BASE.as_millis() as u64 * factor).min(24_000))
}

/// 去掉 URL 查询串（含签名参数），用于判断封面源是否变化。
fn cover_identity(url: &str) -> &str {
    url.split(['?', '#']).next().unwrap_or(url)
}
