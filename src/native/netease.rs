//! 网易云音乐适配：曲目 ID/时长解析、在线歌词/封面获取与本地日志兜底。
//!
//! 网易云桌面端（`cloudmusic.exe`）在不同系统/版本上行为差异很大：
//! - 部分设备（如 Windows 10 上的 3.x 客户端，或关闭了客户端 SMTC 开关的设备）**不会注册
//!   SMTC 会话**，系统媒体会话里只有浏览器等其它来源，WinX 如果只看 SMTC 就完全识别不到网易云；
//! - 即使注册了 SMTC，会话也常只提供标题/歌手/封面/播放控制，时间轴恒为 0 且
//!   `IsPlaybackPositionEnabled=false`。
//!
//! 因此适配器同时使用两条只读路径：
//! 1. 有 SMTC 会话时从会话属性取得标题/歌手/封面/控制；AUMID 命中网易云关键字或用标题/歌手
//!    与本地日志状态匹配（兼容某些设备返回非约定 AUMID）即归入网易云适配；
//! 2. 没有 SMTC 会话（或仅有其它已暂停会话而网易云正在播放）时，直接由 `cloudmusic.elog`
//!    回放当前曲目、真实播放时长/位置、暂停状态与封面 URL，必要时合成媒体快照；同时用
//!    `webdata/file/playingList` 或网易云公开搜索接口匹配歌曲 ID/时长/封面；
//! 3. 后台线程请求歌词接口（新版 `/api/song/lyric/v1` 优先取 `yrc` 逐字歌词，回退旧版
//!    `/api/song/lyric` 的 `lrc.lyric`，兼容标准 LRC 行与网易云返回的
//!    `{"t":毫秒,"c":[{"tx":"..."}]}` JSON 行）与封面图片，绝不阻塞媒体轮询/UI 线程；
//! 4. 没有 SMTC 控制通道时，使用日志中记录的网易云全局快捷键配置发送播放/暂停/上下首；
//!    网络/日志不可用时静默失败，不影响其它播放器。

use std::collections::HashMap;
use std::mem::size_of;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, SystemTime};

use serde_json::Value;
use windows::Win32::Foundation::CloseHandle;
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};

use super::lyrics::{self, Lyrics};
use super::netease_elog::{NeteaseElog, NeteaseHotkeyAction, NeteasePlayback};

const USER_AGENT: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0 Safari/537.36";
const REFERER: &str = "https://music.163.com/";
const HTTP_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_COVER_BYTES: usize = 4 * 1024 * 1024;

/// 判断 SMTC `SourceAppUserModelId` 是否属于网易云音乐。
pub fn is_netease_aumid(aumid: &str) -> bool {
    let lower = aumid.to_ascii_lowercase();
    lower.contains("cloudmusic")
        || lower.contains("netease")
        || lower.contains("163music")
        || lower.contains("wangyi")
        || aumid.contains("网易云")
        || lower.contains("orpheus")
}

/// 判断当前是否有网易云音乐主进程在运行（用于避免回放过期的历史日志）。
pub fn is_netease_process_running() -> bool {
    unsafe {
        let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return false;
        };
        let mut entry = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut found = false;
        let mut has_entry = Process32FirstW(snapshot, &mut entry).is_ok();
        while has_entry {
            let length = entry
                .szExeFile
                .iter()
                .position(|&ch| ch == 0)
                .unwrap_or(entry.szExeFile.len());
            let name = String::from_utf16_lossy(&entry.szExeFile[..length]);
            if netease_process_name_matches(&name) {
                found = true;
                break;
            }
            has_entry = Process32NextW(snapshot, &mut entry).is_ok();
        }
        let _ = CloseHandle(snapshot);
        found
    }
}

fn netease_process_name_matches(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    if lower.contains("reporter")
        || lower.contains("util")
        || lower.contains("crash")
        || lower.ends_with(".dll")
    {
        return false;
    }
    lower == "cloudmusic.exe"
        || lower == "cloudmusic"
        || lower == "neteasecloudmusic.exe"
        || lower.contains("cloudmusic")
}

/// 一首网易云曲目的元数据。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NeteaseTrack {
    pub id: u64,
    pub title: String,
    pub artist: String,
    pub duration_ms: u64,
    pub cover_url: Option<String>,
}

fn normalize_text(text: &str) -> String {
    text.chars()
        .filter(|ch| ch.is_alphanumeric() || ('\u{4e00}'..='\u{9fff}').contains(ch))
        .flat_map(char::to_lowercase)
        .collect()
}

fn artist_matches(smtc_artist: &str, track_artist: &str) -> bool {
    let smtc = normalize_text(smtc_artist);
    if smtc.is_empty() {
        return true;
    }
    let list = normalize_text(track_artist);
    if list.is_empty() {
        return false;
    }
    list.contains(&smtc) || smtc.contains(&list)
}

/// 从候选列表中按标题/歌手选出最匹配的曲目。
fn find_best_match<'a>(
    tracks: &'a [NeteaseTrack],
    title: &str,
    artist: &str,
) -> Option<&'a NeteaseTrack> {
    let title_norm = normalize_text(title);
    if title_norm.is_empty() {
        return None;
    }
    let mut title_only: Option<&NeteaseTrack> = None;
    for track in tracks {
        if normalize_text(&track.title) == title_norm {
            if artist_matches(artist, &track.artist) {
                return Some(track);
            }
            if title_only.is_none() {
                title_only = Some(track);
            }
        }
    }
    if title_only.is_some() {
        return title_only;
    }
    for track in tracks {
        let candidate = normalize_text(&track.title);
        if !candidate.is_empty()
            && (candidate.contains(&title_norm) || title_norm.contains(&candidate))
            && artist_matches(artist, &track.artist)
        {
            return Some(track);
        }
    }
    None
}

fn normalize_cover_url(url: &str) -> Option<String> {
    let trimmed = url.trim();
    if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        Some(trimmed.replacen("http://", "https://", 1))
    } else {
        None
    }
}

fn track_cover_url(value: &Value) -> Option<String> {
    for album_key in ["album", "al"] {
        if let Some(album) = value.get(album_key) {
            for key in ["cover", "picUrl", "blurPicUrl"] {
                if let Some(url) = album.get(key).and_then(Value::as_str) {
                    if let Some(url) = normalize_cover_url(url) {
                        return Some(url);
                    }
                }
            }
        }
    }
    for key in ["cover", "picUrl"] {
        if let Some(url) = value.get(key).and_then(Value::as_str) {
            if let Some(url) = normalize_cover_url(url) {
                return Some(url);
            }
        }
    }
    None
}

fn parse_track_value(value: &Value) -> Option<NeteaseTrack> {
    let id = value.get("id").and_then(|raw| {
        raw.as_u64().or_else(|| {
            raw.as_str()
                .and_then(|text| text.trim().parse::<u64>().ok())
        })
    })?;
    if id == 0 {
        return None;
    }
    let title = value
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    if title.is_empty() {
        return None;
    }
    let duration_ms = value.get("duration").and_then(Value::as_u64).unwrap_or(0);
    let artist = value
        .get("artists")
        .and_then(Value::as_array)
        .map(|artists| {
            artists
                .iter()
                .filter_map(|artist| artist.get("name").and_then(Value::as_str))
                .collect::<Vec<_>>()
                .join(",")
        })
        .unwrap_or_default();
    Some(NeteaseTrack {
        id,
        title,
        artist,
        duration_ms,
        cover_url: track_cover_url(value),
    })
}

fn playing_list_path() -> Option<PathBuf> {
    let mut candidates = Vec::new();
    for env_key in ["LOCALAPPDATA", "APPDATA"] {
        if let Some(root) = std::env::var_os(env_key) {
            candidates.push(
                PathBuf::from(root)
                    .join("NetEase")
                    .join("CloudMusic")
                    .join("webdata")
                    .join("file")
                    .join("playingList"),
            );
        }
    }
    candidates.into_iter().find(|path| path.is_file())
}

/// 网易云本地播放列表明细缓存：按文件 mtime 复用解析结果，避免每次轮询都重读 70KB JSON。
#[derive(Default)]
struct NeteaseCatalog {
    modified: Option<SystemTime>,
    tracks: Vec<NeteaseTrack>,
}

impl NeteaseCatalog {
    fn reload(&mut self) {
        let Some(path) = playing_list_path() else {
            return;
        };
        let Ok(metadata) = std::fs::metadata(&path) else {
            return;
        };
        let modified = metadata.modified().ok();
        if modified.is_some() && modified == self.modified && !self.tracks.is_empty() {
            return;
        }
        let Ok(text) = std::fs::read_to_string(&path) else {
            return;
        };
        let Ok(json) = serde_json::from_str::<Value>(&text) else {
            return;
        };
        let mut tracks = Vec::new();
        if let Some(list) = json.get("list").and_then(Value::as_array) {
            for item in list {
                if let Some(track) = item.get("track").and_then(parse_track_value) {
                    tracks.push(track);
                }
            }
        }
        self.modified = modified;
        self.tracks = tracks;
    }

    fn lookup(&mut self, title: &str, artist: &str) -> Option<NeteaseTrack> {
        self.reload();
        find_best_match(&self.tracks, title, artist).cloned()
    }
}

fn http_client() -> Option<reqwest::blocking::Client> {
    reqwest::blocking::Client::builder()
        .timeout(HTTP_TIMEOUT)
        .connect_timeout(Duration::from_secs(3))
        .user_agent(USER_AGENT)
        .build()
        .ok()
}

fn search_track(title: &str, artist: &str) -> Option<NeteaseTrack> {
    let client = http_client()?;
    let query = format!("{} {}", title.trim(), artist.trim())
        .trim()
        .to_string();
    if query.is_empty() {
        return None;
    }
    let response = client
        .get("https://music.163.com/api/search/get/web")
        .query(&[
            ("s", query.as_str()),
            ("type", "1"),
            ("limit", "8"),
            ("offset", "0"),
        ])
        .header("Referer", REFERER)
        .send()
        .ok()?;
    if !response.status().is_success() {
        return None;
    }
    let text = response.text().ok()?;
    let json: Value = serde_json::from_str(&text).ok()?;
    let songs = json.get("result")?.get("songs")?.as_array()?;
    let tracks: Vec<NeteaseTrack> = songs.iter().filter_map(parse_track_value).collect();
    find_best_match(&tracks, title, artist)
        .cloned()
        .or_else(|| tracks.into_iter().next())
}

fn parse_lyric_response(json: &Value, duration_ms: u64) -> Option<Lyrics> {
    let total = (duration_ms > 0).then_some(duration_ms);
    if let Some(yrc_text) = json
        .get("yrc")
        .and_then(|yrc| yrc.get("lyric"))
        .and_then(Value::as_str)
        .filter(|text| !text.trim().is_empty())
    {
        if let Some(parsed) = lyrics::parse_netease_yrc_text(yrc_text, total) {
            return Some(parsed);
        }
    }
    let text = json.get("lrc")?.get("lyric")?.as_str()?;
    if text.trim().is_empty() {
        return None;
    }
    lyrics::parse_netease_lrc_text(text, total)
}

fn fetch_lyrics_for_track(track: &NeteaseTrack) -> Option<Arc<Lyrics>> {
    let client = http_client()?;
    let id = track.id.to_string();
    // 优先新版歌词接口（含 YRC 逐字歌词）；旧接口作为兼容兜底。
    let yrc_response = client
        .get("https://music.163.com/api/song/lyric/v1")
        .query(&[
            ("id", id.as_str()),
            ("cp", "false"),
            ("lv", "0"),
            ("kv", "0"),
            ("tv", "0"),
            ("rv", "0"),
            ("yv", "0"),
            ("ytv", "0"),
            ("yrv", "0"),
        ])
        .header("Referer", REFERER)
        .send();
    if let Ok(response) = yrc_response {
        if response.status().is_success() {
            if let Ok(text) = response.text() {
                if let Ok(json) = serde_json::from_str::<Value>(&text) {
                    if let Some(lyrics) = parse_lyric_response(&json, track.duration_ms) {
                        return Some(Arc::new(lyrics));
                    }
                }
            }
        }
    }
    let response = client
        .get("https://music.163.com/api/song/lyric")
        .query(&[
            ("id", id.as_str()),
            ("lv", "-1"),
            ("kv", "-1"),
            ("tv", "-1"),
        ])
        .header("Referer", REFERER)
        .send()
        .ok()?;
    if !response.status().is_success() {
        return None;
    }
    let text = response.text().ok()?;
    let json: Value = serde_json::from_str(&text).ok()?;
    parse_lyric_response(&json, track.duration_ms).map(Arc::new)
}

fn fetch_cover_url_for_track(track: &NeteaseTrack) -> Option<String> {
    if let Some(url) = track.cover_url.as_deref() {
        return Some(url.to_string());
    }
    let client = http_client()?;
    let id = track.id.to_string();
    let ids = format!("[{}]", track.id);
    let response = client
        .get("https://music.163.com/api/song/detail/")
        .query(&[("id", id.as_str()), ("ids", ids.as_str())])
        .header("Referer", REFERER)
        .send()
        .ok()?;
    if !response.status().is_success() {
        return None;
    }
    let text = response.text().ok()?;
    let json: Value = serde_json::from_str(&text).ok()?;
    let song = json.get("songs")?.as_array()?.first()?;
    track_cover_url(song)
}

fn fetch_cover_bytes(cover_url: &str) -> Option<Arc<[u8]>> {
    let client = http_client()?;
    let response = client
        .get(cover_url)
        .header("Referer", REFERER)
        .send()
        .ok()?;
    if !response.status().is_success() {
        return None;
    }
    if response
        .content_length()
        .is_some_and(|length| length as usize > MAX_COVER_BYTES)
    {
        return None;
    }
    let bytes = response.bytes().ok()?;
    if bytes.is_empty() || bytes.len() > MAX_COVER_BYTES {
        return None;
    }
    Some(Arc::from(bytes.as_ref()))
}

fn load_payload_for_track(
    title: &str,
    artist: &str,
    local_track: Option<NeteaseTrack>,
) -> (Option<Arc<Lyrics>>, Option<u64>, Option<Arc<[u8]>>) {
    let Some(track) = local_track.or_else(|| search_track(title, artist)) else {
        return (None, None, None);
    };
    let duration_ms = (track.duration_ms > 0).then_some(track.duration_ms);
    let lyrics = fetch_lyrics_for_track(&track);
    let cover = fetch_cover_url_for_track(&track).and_then(|url| fetch_cover_bytes(&url));
    (lyrics, duration_ms, cover)
}

struct NeteaseOutcome {
    key: String,
    lyrics: Option<Arc<Lyrics>>,
    duration_ms: Option<u64>,
    cover: Option<Arc<[u8]>>,
}

/// 一次网易云同步的结果：时长、歌词、封面字节与实时播放状态（来自 elog 日志回放）。
pub struct NeteaseSync {
    pub duration_ms: Option<u64>,
    pub lyrics: Option<Arc<Lyrics>>,
    pub playback: Option<NeteasePlayback>,
    pub cover: Option<Arc<[u8]>>,
}

/// 网易云歌词后台加载器：媒体工作线程只做队列同步，网络请求在独立线程执行。
pub struct NeteaseLyricsService {
    catalog: NeteaseCatalog,
    elog: NeteaseElog,
    tx: Sender<NeteaseOutcome>,
    rx: Receiver<NeteaseOutcome>,
    pending_key: String,
    attempted_key: String,
    cache: HashMap<String, Arc<Lyrics>>,
    duration_cache: HashMap<String, u64>,
    cover_cache: HashMap<String, Arc<[u8]>>,
}

impl NeteaseLyricsService {
    pub fn new() -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            catalog: NeteaseCatalog::default(),
            elog: NeteaseElog::new(),
            tx,
            rx,
            pending_key: String::new(),
            attempted_key: String::new(),
            cache: HashMap::new(),
            duration_cache: HashMap::new(),
            cover_cache: HashMap::new(),
        }
    }

    pub fn reset(&mut self) {
        self.pending_key.clear();
        self.attempted_key.clear();
        while self.rx.try_recv().is_ok() {}
    }

    pub(super) fn reset_track(&mut self) {
        self.pending_key.clear();
        self.attempted_key.clear();
    }

    /// 读取本地日志得到当前网易云播放状态（即使没有 SMTC 会话也可用）。
    pub fn poll_playback(&mut self) -> Option<NeteasePlayback> {
        self.elog.poll()
    }

    /// 没有 SMTC 会话时通过客户端全局快捷键发送控制动作。
    pub fn send_hotkey(&self, action: NeteaseHotkeyAction) -> bool {
        self.elog.send_hotkey(action)
    }

    /// 同步当前网易云曲目的时长、歌词、封面与实时播放位置：
    /// 歌词/封面未就绪时会在后台请求并返回 `None`，下次轮询继续返回缓存结果。
    pub fn sync(&mut self, title: &str, artist: &str, key: &str, want_lyrics: bool) -> NeteaseSync {
        let mut local = self.catalog.lookup(title, artist);
        let raw_playback = self.elog.poll();
        let mut playback = raw_playback;
        if let Some(current) = playback.as_ref() {
            let matches = playback_matches_track(current, title, artist)
                || local
                    .as_ref()
                    .is_some_and(|track| track.id == current.song_id);
            if !matches {
                playback = None;
            }
        }
        if let Some(current) = playback.as_ref() {
            let mut track = NeteaseTrack {
                id: current.song_id,
                title: if current.title.trim().is_empty() {
                    title.to_string()
                } else {
                    current.title.clone()
                },
                artist: if current.artist.trim().is_empty() {
                    artist.to_string()
                } else {
                    current.artist.clone()
                },
                duration_ms: current.duration_ms,
                cover_url: current.cover_url.clone(),
            };
            if let Some(existing) = local.as_ref() {
                if existing.id == track.id {
                    if existing.duration_ms > track.duration_ms {
                        track.duration_ms = existing.duration_ms;
                    }
                    if track.title.trim().is_empty() {
                        track.title = existing.title.clone();
                    }
                    if track.artist.trim().is_empty() {
                        track.artist = existing.artist.clone();
                    }
                    if track.cover_url.is_none() {
                        track.cover_url = existing.cover_url.clone();
                    }
                }
            }
            local = Some(track);
        }
        let mut duration_ms = local
            .as_ref()
            .map(|track| track.duration_ms)
            .filter(|duration| *duration > 0)
            .or_else(|| {
                playback
                    .as_ref()
                    .map(|current| current.duration_ms)
                    .filter(|duration| *duration > 0)
            });

        loop {
            match self.rx.try_recv() {
                Ok(outcome) => {
                    if let Some(duration) = outcome.duration_ms.filter(|duration| *duration > 0) {
                        self.duration_cache.insert(outcome.key.clone(), duration);
                    }
                    if let Some(lyrics) = outcome.lyrics {
                        self.cache.insert(outcome.key.clone(), lyrics);
                    }
                    if let Some(cover) = outcome.cover {
                        self.cover_cache.insert(outcome.key.clone(), cover);
                    }
                    if outcome.key == key {
                        self.pending_key.clear();
                        self.attempted_key = key.to_string();
                    }
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => break,
            }
        }

        let lyrics = self.cache.get(key).cloned();
        let cover = self.cover_cache.get(key).cloned();
        if duration_ms.is_none() {
            duration_ms = self.duration_cache.get(key).copied();
        }
        if lyrics.is_none() && want_lyrics && self.pending_key != key && self.attempted_key != key {
            let tx = self.tx.clone();
            let key_owned = key.to_string();
            let title_owned = title.to_string();
            let artist_owned = artist.to_string();
            self.pending_key = key.to_string();
            let spawned = thread::Builder::new()
                .name("winx-netease-lyrics".to_string())
                .spawn(move || {
                    let (lyrics, duration_ms, cover) =
                        load_payload_for_track(&title_owned, &artist_owned, local);
                    let _ = tx.send(NeteaseOutcome {
                        key: key_owned,
                        lyrics,
                        duration_ms,
                        cover,
                    });
                });
            if spawned.is_err() {
                self.pending_key.clear();
                self.attempted_key = key.to_string();
            }
        }
        NeteaseSync {
            duration_ms,
            lyrics,
            playback,
            cover,
        }
    }
}

pub(super) fn playback_matches_track(
    playback: &NeteasePlayback,
    title: &str,
    artist: &str,
) -> bool {
    if playback.title.trim().is_empty() || title.trim().is_empty() {
        return false;
    }
    normalize_text(&playback.title) == normalize_text(title)
        && artist_matches(artist, &playback.artist)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_netease_sessions_and_processes() {
        assert!(is_netease_aumid("cloudmusic.exe"));
        assert!(is_netease_aumid("CloudMusic"));
        assert!(is_netease_aumid("com.netease.cloudmusic"));
        assert!(is_netease_aumid("163music"));
        assert!(is_netease_aumid("NetEaseCloudMusic"));
        assert!(!is_netease_aumid("MSEdge"));
        assert!(!is_netease_aumid("kugou"));
        assert!(netease_process_name_matches("cloudmusic.exe"));
        assert!(netease_process_name_matches("CloudMusic"));
        assert!(netease_process_name_matches("NeteaseCloudMusic.exe"));
        assert!(!netease_process_name_matches("cloudmusic_reporter.exe"));
        assert!(!netease_process_name_matches("cloudmusic_util.exe"));
        assert!(!netease_process_name_matches("cloudmusic.dll"));
    }

    #[test]
    fn parses_track_cover_url_from_playing_list() {
        let value: Value = serde_json::from_str(
            r#"{
                "id": "441491828",
                "name": "水星记",
                "duration": 325266,
                "artists": [{"name": "郭顶"}],
                "album": {
                    "name": "飞行器的执行周期",
                    "cover": "http://p3.music.126.net/wSMfGvFzOAYRU_yVIfquAA==/2946691248081599.jpg"
                }
            }"#,
        )
        .unwrap();
        let track = parse_track_value(&value).expect("应解析曲目");
        assert_eq!(track.id, 441_491_828);
        assert_eq!(
            track.cover_url.as_deref(),
            Some("https://p3.music.126.net/wSMfGvFzOAYRU_yVIfquAA==/2946691248081599.jpg")
        );
    }

    #[test]
    fn matches_track_by_title_and_partial_artist() {
        let tracks = vec![
            NeteaseTrack {
                id: 1,
                title: "We Don't Talk Anymore (Mr. Collipark Remix)".to_string(),
                artist: "Charlie Puth,Selena Gomez,Mr. Collipark".to_string(),
                duration_ms: 254_400,
                cover_url: None,
            },
            NeteaseTrack {
                id: 2,
                title: "The Way I Still Love You".to_string(),
                artist: "Reynard Silva".to_string(),
                duration_ms: 228_080,
                cover_url: None,
            },
        ];
        let matched = find_best_match(
            &tracks,
            "we don’t talk anymore (mr. collipark remix)",
            "Charlie Puth",
        )
        .expect("应匹配标题与部分歌手");
        assert_eq!(matched.id, 1);
        let matched =
            find_best_match(&tracks, "The Way I Still Love You", "Reynard Silva").unwrap();
        assert_eq!(matched.id, 2);
        assert!(find_best_match(&tracks, "不存在的歌", "未知").is_none());
    }

    #[test]
    fn parses_netease_lyric_api_response() {
        let json: Value = serde_json::from_str(
            r#"{
                "code": 200,
                "lrc": { "lyric": "{\"t\":0,\"c\":[{\"tx\":\"作词: \"},{\"tx\":\"A\"}]}\n[00:03.50]Hello\n[00:05.00]World\n" },
                "tlyric": { "lyric": "[00:03.50]你好\n" }
            }"#,
        )
        .unwrap();
        let lyrics = parse_lyric_response(&json, 200_000).expect("应解析歌词");
        assert_eq!(lyrics.total_ms, Some(200_000));
        assert_eq!(lyrics.lines[0].text, "作词: A");
        assert_eq!(lyrics.lines[0].start_ms, 0);
        assert_eq!(lyrics.lines[1].text, "Hello");
        assert_eq!(lyrics.lines[1].start_ms, 3_500);
        assert_eq!(lyrics.lines[2].text, "World");
        assert_eq!(lyrics.line_at(4_000).unwrap().text, "Hello");
        let empty: Value = serde_json::from_str(r#"{"code":200,"nolyric":true}"#).unwrap();
        assert!(parse_lyric_response(&empty, 0).is_none());
    }

    #[test]
    fn prefers_netease_yrc_word_timing_over_lrc() {
        let json: Value = serde_json::from_str(
            r#"{
                "code": 200,
                "yrc": { "lyric": "[1000,2000](1000,500,0)逐(1500,500,0)字" },
                "lrc": { "lyric": "[00:01.00]逐字\n" }
            }"#,
        )
        .unwrap();
        let lyrics = parse_lyric_response(&json, 200_000).expect("应优先解析 YRC");
        assert_eq!(lyrics.total_ms, Some(200_000));
        assert_eq!(lyrics.lines[0].text, "逐字");
        assert_eq!(lyrics.lines[0].words.len(), 2);
        assert_eq!(lyrics.lines[0].words[0].start_ms, 1_000);
        assert_eq!(lyrics.lines[0].words[1].start_ms, 1_500);
    }
}
