//! QQ 音乐适配：在线匹配歌曲并获取 LRC 歌词。
//!
//! QQ 音乐（`QQMusic.exe` / `Tencent.QQMusic`）的 SMTC 会话提供标题/歌手/专辑/封面、
//! 上一首/下一首/播放暂停以及**可用的时间轴**（进度位置实时推进），所以进度条与歌词
//! 同步直接使用 SMTC 时间轴即可；唯一缺口是 Windows SMTC 没有歌词接口。
//!
//! 歌词获取流程（与网易云适配一样只读、独立线程、不阻塞 UI/媒体轮询）：
//! 1. 优先读取 QQ 音乐桌面端刚缓存的本地 QRC 歌词（`QQMusicLyricNew/<歌手> - <歌名> - <秒> - <专辑>_qm.qrc`，
//!    通过 `WebkitCachePath.ini` 定位缓存根目录）：按「标题 + 歌手 + 专辑」精确匹配当前版本，
//!    用 [`super::qq_qrc`] 解密并解析，与 QQ 客户端歌词面板使用同一份时间轴——Live / 现场版 /
//!    新发行专辑等在线搜索索引滞后或容易串版本的曲目因此不会显示成录音室版歌词；
//! 2. 本地缓存未命中时，用 QQ 音乐公开搜索接口按「标题 + 歌手」匹配当前曲目取得 `songmid`
//!    （必要时回退去括号限定词的主标题，`outCharset=utf-8` 保证 UTF-8 JSON），再用 `songmid`
//!    请求歌曲详情与歌词接口（`nobase64=1`）；只有在详情标题/专辑与当前 SMTC 曲目版本匹配时
//!    才采用在线歌词，避免把录音室版歌词错配到 Live 版；
//! 3. 同时从歌曲详情（`fcg_play_single_song.fcg`）读取 `file.b_30s/e_30s`：
//!    VIP 歌曲 60 秒试听时 SMTC 时间轴只给出片段内相对进度（0..60s），而歌词仍按整首
//!    歌曲的原始时间轴高亮，因此需要把试听片段起点叠加到歌词查找位置；
//! 4. 内存按曲目缓存；网络失败静默返回空结果，不影响播放控制、封面/图标与主题色。

use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use serde_json::Value;

use super::lyrics::{self, Lyrics};
use super::qq_qrc;

const USER_AGENT: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0 Safari/537.36";
const REFERER: &str = "https://y.qq.com/";
const HTTP_TIMEOUT: Duration = Duration::from_secs(5);

/// 判断 SMTC `SourceAppUserModelId` 是否属于 QQ 音乐。
pub fn is_qqmusic_aumid(aumid: &str) -> bool {
    let lower = aumid.to_ascii_lowercase();
    lower.contains("qqmusic") || lower.contains("tencent.qqmusic") || aumid.contains("QQ音乐")
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct QqTrack {
    song_mid: String,
    title: String,
    artist: String,
    duration_ms: u64,
}

/// QQ 音乐试听片段信息（来自歌曲详情接口的 `file.b_30s/e_30s`）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct QqPreview {
    /// 整首歌曲时长（毫秒）。
    pub full_duration_ms: u64,
    /// 试听片段在原曲中的起始时间（毫秒）。
    pub preview_start_ms: u64,
    /// 试听片段时长（毫秒）。
    pub preview_duration_ms: u64,
}

impl QqPreview {
    /// 若 SMTC 时间轴总时长表明当前播放的是试听片段，返回歌词查找需要叠加的原曲起点。
    ///
    /// 正常播放整曲、免费歌曲（试听从 0 开始）或详情信息缺失时返回 0。
    pub fn lyric_offset_for_timeline(&self, timeline_duration_ms: u64) -> u64 {
        if self.preview_start_ms == 0
            || self.preview_duration_ms == 0
            || timeline_duration_ms == 0
            || self.full_duration_ms == 0
        {
            return 0;
        }
        let preview_end = self
            .preview_start_ms
            .saturating_add(self.preview_duration_ms);
        let timeline_matches_preview =
            timeline_duration_ms.abs_diff(self.preview_duration_ms) <= 5_000;
        let range_within_song = preview_end <= self.full_duration_ms.saturating_add(2_000);
        let timeline_shorter_than_song =
            self.full_duration_ms > timeline_duration_ms.saturating_add(2_000);
        if timeline_matches_preview && range_within_song && timeline_shorter_than_song {
            self.preview_start_ms
        } else {
            0
        }
    }
}

/// 一次 QQ 音乐后台加载的结果：歌词与试听片段信息。
#[derive(Clone, Debug, Default)]
pub struct QqSync {
    pub lyrics: Option<Arc<Lyrics>>,
    pub preview: Option<QqPreview>,
}

/// 歌曲详情：试听信息 + 用于确认版本的标题/专辑。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct QqDetail {
    preview: QqPreview,
    title: String,
    album: String,
}

#[derive(Clone, Debug)]
struct LocalQrcEntry {
    path: PathBuf,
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

fn find_best_match<'a>(tracks: &'a [QqTrack], title: &str, artist: &str) -> Option<&'a QqTrack> {
    let title_norm = normalize_text(title);
    if title_norm.is_empty() {
        return None;
    }
    let mut title_only = None;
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

fn parse_search_response(text: &str, title: &str, artist: &str) -> Option<QqTrack> {
    let json: Value = serde_json::from_str(text).ok()?;
    let song_section = json.get("data")?.get("song")?;
    let tracks: Vec<QqTrack> =
        if let Some(items) = song_section.get("itemlist").and_then(Value::as_array) {
            // smartbox 接口字段：mid / name / singer（字符串）
            items
                .iter()
                .filter_map(|song| {
                    let song_mid = song
                        .get("mid")
                        .or_else(|| song.get("songmid"))
                        .and_then(Value::as_str)?
                        .trim()
                        .to_string();
                    if song_mid.is_empty() {
                        return None;
                    }
                    let title = song
                        .get("name")
                        .or_else(|| song.get("songname"))
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .trim()
                        .to_string();
                    if title.is_empty() {
                        return None;
                    }
                    let artist = match song.get("singer") {
                        Some(Value::String(text)) => text.trim().to_string(),
                        Some(Value::Array(singers)) => singers
                            .iter()
                            .filter_map(|singer| {
                                singer
                                    .as_str()
                                    .or_else(|| singer.get("name").and_then(Value::as_str))
                            })
                            .collect::<Vec<_>>()
                            .join(","),
                        _ => String::new(),
                    };
                    Some(QqTrack {
                        song_mid,
                        title,
                        artist,
                        duration_ms: 0,
                    })
                })
                .collect()
        } else {
            // 兼容 client_search_cp 返回的 list 结构（songmid / songname / singer[] / interval）。
            song_section
                .get("list")
                .and_then(Value::as_array)?
                .iter()
                .filter_map(|song| {
                    let song_mid = song
                        .get("songmid")
                        .or_else(|| song.get("mid"))
                        .and_then(Value::as_str)?
                        .trim()
                        .to_string();
                    if song_mid.is_empty() {
                        return None;
                    }
                    let title = song
                        .get("songname")
                        .or_else(|| song.get("name"))
                        .or_else(|| song.get("title"))
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .trim()
                        .to_string();
                    if title.is_empty() {
                        return None;
                    }
                    let artist = song
                        .get("singer")
                        .and_then(Value::as_array)
                        .map(|singers| {
                            singers
                                .iter()
                                .filter_map(|singer| singer.get("name").and_then(Value::as_str))
                                .collect::<Vec<_>>()
                                .join(",")
                        })
                        .unwrap_or_default();
                    let interval_secs = song.get("interval").and_then(Value::as_u64).unwrap_or(0);
                    Some(QqTrack {
                        song_mid,
                        title,
                        artist,
                        duration_ms: interval_secs.saturating_mul(1000),
                    })
                })
                .collect()
        };
    find_best_match(&tracks, title, artist)
        .cloned()
        .or_else(|| {
            // 标题没有命中时，仅接受歌手匹配的结果，避免拿到完全不相关歌曲的歌词。
            let smtc_artist = normalize_text(artist);
            if smtc_artist.is_empty() {
                return None;
            }
            tracks
                .iter()
                .find(|track| artist_matches(artist, &track.artist))
                .cloned()
        })
}

/// 去掉标题中的括号限定词（如「(氛围节奏版)」「（Live）」「[DJ版]」），
/// 用于生成搜索兜底查询：QQ 音乐 smartbox 对带括号的长标题经常返回 0 结果，
/// 但去掉括号后的主标题能正常命中同一首歌。
fn strip_title_qualifiers(title: &str) -> String {
    let mut output = String::with_capacity(title.len());
    let mut depth = 0i32;
    for ch in title.chars() {
        match ch {
            '(' | '（' | '[' | '【' | '{' | '｛' => depth += 1,
            ')' | '）' | ']' | '】' | '}' | '｝' => {
                if depth > 0 {
                    depth -= 1;
                }
            }
            _ if depth == 0 => output.push(ch),
            _ => {}
        }
    }
    let trimmed = output.trim();
    if trimmed.is_empty() {
        title.trim().to_string()
    } else {
        trimmed.to_string()
    }
}

fn primary_artist(artist: &str) -> String {
    artist
        .split(['/', ',', '&', '、', ';', '；'])
        .map(str::trim)
        .find(|part| !part.is_empty())
        .unwrap_or("")
        .to_string()
}

fn search_queries(title: &str, artist: &str) -> Vec<String> {
    let title = title.trim();
    let artist = artist.trim();
    let stripped = strip_title_qualifiers(title);
    let primary = primary_artist(artist);
    let mut candidates = Vec::new();
    let mut push = |query: String| {
        let query = query.trim().to_string();
        if !query.is_empty() && !candidates.contains(&query) {
            candidates.push(query);
        }
    };
    push(format!("{title} {artist}"));
    push(format!("{stripped} {artist}"));
    push(format!("{stripped} {primary}"));
    push(stripped.clone());
    push(title.to_string());
    if let Some((before_dash, _)) = stripped.split_once(" - ") {
        push(format!("{} {artist}", before_dash.trim()));
        push(before_dash.trim().to_string());
    }
    candidates
}

fn http_client() -> Option<reqwest::blocking::Client> {
    reqwest::blocking::Client::builder()
        .timeout(HTTP_TIMEOUT)
        .connect_timeout(Duration::from_secs(3))
        .user_agent(USER_AGENT)
        .build()
        .ok()
}

fn search_track(client: &reqwest::blocking::Client, title: &str, artist: &str) -> Option<QqTrack> {
    let queries = search_queries(title, artist);
    for query in queries {
        let Ok(response) = client
            .get("https://c.y.qq.com/splcloud/fcgi-bin/smartbox_new.fcg")
            .query(&[
                ("key", query.as_str()),
                ("format", "json"),
                ("g_tk", "5381"),
                ("inCharset", "utf8"),
                ("outCharset", "utf-8"),
                ("platform", "yqq.json"),
            ])
            .header("Referer", REFERER)
            .send()
        else {
            continue;
        };
        if !response.status().is_success() {
            continue;
        }
        let Ok(text) = response.text() else {
            continue;
        };
        if let Some(track) = parse_search_response(&text, title, artist) {
            return Some(track);
        }
    }
    None
}

fn decode_html_entities(text: &str) -> String {
    if !text.contains('&') {
        return text.to_string();
    }
    text.replace("&apos;", "'")
        .replace("&quot;", "\"")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}

fn parse_lyric_response(text: &str, duration_ms: u64) -> Option<Lyrics> {
    let json: Value = serde_json::from_str(text).ok()?;
    let lyric = json.get("lyric")?.as_str()?.trim();
    if lyric.is_empty() {
        return None;
    }
    let lyric = decode_html_entities(lyric);
    let mut lyrics = lyrics::parse_lrc_text(&lyric)?;
    if duration_ms > 0 {
        lyrics.total_ms = Some(duration_ms);
    }
    Some(lyrics)
}

fn parse_detail_response(text: &str) -> Option<QqDetail> {
    let json: Value = serde_json::from_str(text).ok()?;
    let song = json.get("data")?.as_array()?.first()?;
    let full_duration_ms = song
        .get("interval")
        .and_then(Value::as_u64)
        .unwrap_or(0)
        .saturating_mul(1000);
    let file = song.get("file");
    let preview_start_ms = file
        .and_then(|file| file.get("b_30s"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let preview_end_ms = file
        .and_then(|file| file.get("e_30s"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let title = song
        .get("title")
        .or_else(|| song.get("name"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let album = song
        .get("album")
        .and_then(|album| album.get("name"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    Some(QqDetail {
        preview: QqPreview {
            full_duration_ms,
            preview_start_ms,
            preview_duration_ms: preview_end_ms.saturating_sub(preview_start_ms),
        },
        title,
        album,
    })
}

fn fetch_track_detail(client: &reqwest::blocking::Client, song_mid: &str) -> Option<QqDetail> {
    let response = client
        .get("https://c.y.qq.com/v8/fcg-bin/fcg_play_single_song.fcg")
        .query(&[
            ("songmid", song_mid),
            ("format", "json"),
            ("inCharset", "utf8"),
            ("outCharset", "utf-8"),
        ])
        .header("Referer", REFERER)
        .send()
        .ok()?;
    if !response.status().is_success() {
        return None;
    }
    let text = response.text().ok()?;
    parse_detail_response(&text)
}

fn fetch_lyrics_for_track(
    client: &reqwest::blocking::Client,
    track: &QqTrack,
    duration_ms: u64,
) -> Option<Arc<Lyrics>> {
    let response = client
        .get("https://c.y.qq.com/lyric/fcgi-bin/fcg_query_lyric_new.fcg")
        .query(&[
            ("songmid", track.song_mid.as_str()),
            ("format", "json"),
            ("nobase64", "1"),
            ("g_tk", "5381"),
            ("loginUin", "0"),
            ("hostUin", "0"),
            ("platform", "yqq"),
            ("needNewCode", "0"),
        ])
        .header("Referer", REFERER)
        .send()
        .ok()?;
    if !response.status().is_success() {
        return None;
    }
    let text = response.text().ok()?;
    parse_lyric_response(&text, duration_ms).map(Arc::new)
}

fn qq_lyric_cache_dirs() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    let mut push = |path: PathBuf| {
        if path.is_dir() && !dirs.contains(&path) {
            dirs.push(path);
        }
    };
    let mut add_base = |base: PathBuf| {
        let ini = base.join("WebkitCachePath.ini");
        if let Ok(text) = fs::read_to_string(&ini) {
            for line in text.lines() {
                let line = line.trim();
                if let Some(value) = line.strip_prefix("Path=") {
                    let value = value.trim().trim_matches('"');
                    if !value.is_empty() {
                        let webkit = PathBuf::from(value);
                        if let Some(parent) = webkit.parent() {
                            push(parent.join("QQMusicLyricNew"));
                        }
                        push(webkit.join("QQMusicLyricNew"));
                    }
                }
            }
        }
        push(base.join("QQMusicLyricNew"));
    };
    if let Some(roaming) = std::env::var_os("APPDATA") {
        add_base(PathBuf::from(roaming).join("Tencent").join("QQMusic"));
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        add_base(PathBuf::from(local).join("Tencent").join("QQMusic"));
    }
    dirs
}

/// 解析本地缓存文件名：`<歌手> - <歌名> - <秒> - <专辑>_qm.qrc`。
fn parse_local_qrc_name(name: &str) -> Option<(String, String, String, u64)> {
    let stem = name.strip_suffix("_qm.qrc")?;
    let separators: Vec<usize> = stem.match_indices(" - ").map(|(index, _)| index).collect();
    for pair in separators.windows(2) {
        let duration_start = pair[0] + 3;
        let duration_end = pair[1];
        let Some(segment) = stem.get(duration_start..duration_end) else {
            continue;
        };
        if segment.is_empty() || !segment.chars().all(|ch| ch.is_ascii_digit()) {
            continue;
        }
        let Ok(duration_s) = segment.parse::<u64>() else {
            continue;
        };
        let Some(prefix) = stem.get(..pair[0]) else {
            continue;
        };
        let Some((artist, title)) = prefix.split_once(" - ") else {
            continue;
        };
        let album = stem.get(duration_end + 3..)?.trim().to_string();
        return Some((
            artist.trim().to_string(),
            title.trim().to_string(),
            album,
            duration_s,
        ));
    }
    None
}

fn find_local_qrc_in_dirs(
    dirs: &[PathBuf],
    title: &str,
    artist: &str,
    album: &str,
    duration_ms: u64,
) -> Option<Arc<Lyrics>> {
    let current_title = normalize_text(title);
    if current_title.is_empty() {
        return None;
    }
    let current_album = normalize_text(album);
    let mut best: Option<(i32, LocalQrcEntry)> = None;
    for dir in dirs {
        let Ok(entries) = fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let Some(name) = entry.file_name().to_str().map(str::to_string) else {
                continue;
            };
            let Some((file_artist, file_title, file_album, file_duration_s)) =
                parse_local_qrc_name(&name)
            else {
                continue;
            };
            if normalize_text(&file_title) != current_title {
                continue;
            }
            if !artist_matches(artist, &file_artist) {
                continue;
            }
            let file_album_norm = normalize_text(&file_album);
            let mut score = 0i32;
            if !current_album.is_empty() && !file_album_norm.is_empty() {
                if current_album == file_album_norm {
                    score += 4;
                } else {
                    score -= 2;
                }
            }
            if duration_ms > 0
                && file_duration_s > 0
                && duration_ms.abs_diff(file_duration_s.saturating_mul(1000)) <= 3_000
            {
                score += 1;
            }
            if best
                .as_ref()
                .map_or(true, |(best_score, _)| score > *best_score)
            {
                best = Some((score, LocalQrcEntry { path: entry.path() }));
            }
        }
    }
    let (_, entry) = best?;
    let bytes = fs::read(&entry.path).ok()?;
    let xml = qq_qrc::decrypt_local_qrc(&bytes)?;
    qq_qrc::parse_qrc_xml(&xml).map(Arc::new)
}

fn load_local_qrc(
    dirs: &[PathBuf],
    title: &str,
    artist: &str,
    album: &str,
    duration_ms: u64,
) -> Option<Arc<Lyrics>> {
    if let Some(lyrics) = find_local_qrc_in_dirs(dirs, title, artist, album, duration_ms) {
        return Some(lyrics);
    }
    if dirs.is_empty() {
        return None;
    }
    // 刚切歌时 QQ 客户端可能还在写歌词缓存，短暂重试几次再回退在线接口。
    for _ in 0..3 {
        thread::sleep(Duration::from_millis(200));
        if let Some(lyrics) = find_local_qrc_in_dirs(dirs, title, artist, album, duration_ms) {
            return Some(lyrics);
        }
    }
    None
}

fn has_title_qualifier(title: &str) -> bool {
    strip_title_qualifiers(title) != title.trim()
}

fn detail_matches_version(detail: &QqDetail, current_title: &str, current_album: &str) -> bool {
    let current = normalize_text(current_title);
    if current.is_empty() {
        return false;
    }
    let detail_title = normalize_text(&detail.title);
    if detail_title == current {
        return true;
    }
    let album_current = normalize_text(current_album);
    let album_detail = normalize_text(&detail.album);
    if !album_current.is_empty() && !album_detail.is_empty() && album_current == album_detail {
        let current_base = normalize_text(&strip_title_qualifiers(current_title));
        let detail_base = normalize_text(&strip_title_qualifiers(&detail.title));
        if !current_base.is_empty() && current_base == detail_base {
            return true;
        }
    }
    false
}

fn load_payload(
    title: &str,
    artist: &str,
    album: &str,
    duration_ms: u64,
    local_dirs: &[PathBuf],
) -> QqSync {
    let local = load_local_qrc(local_dirs, title, artist, album, duration_ms);
    let Some(client) = http_client() else {
        return QqSync {
            lyrics: local,
            preview: None,
        };
    };
    let Some(track) = search_track(&client, title, artist) else {
        return QqSync {
            lyrics: local,
            preview: None,
        };
    };
    let detail = fetch_track_detail(&client, &track.song_mid);
    let version_ok = match detail.as_ref() {
        Some(detail) => detail_matches_version(detail, title, album),
        None => {
            !has_title_qualifier(title) && normalize_text(&track.title) == normalize_text(title)
        }
    };
    let preview = if version_ok {
        detail.as_ref().map(|detail| detail.preview)
    } else {
        None
    };
    let lyrics = match local {
        Some(lyrics) => Some(lyrics),
        None if version_ok => {
            let full_duration_ms = preview
                .map(|preview| preview.full_duration_ms)
                .filter(|ms| *ms > 0)
                .unwrap_or(track.duration_ms);
            fetch_lyrics_for_track(&client, &track, full_duration_ms)
        }
        None => None,
    };
    QqSync { lyrics, preview }
}

/// QQ 音乐歌词后台加载器（内存缓存 + 独立网络线程）。
pub struct QqLyricsService {
    tx: Sender<(String, QqSync)>,
    rx: Receiver<(String, QqSync)>,
    pending_key: String,
    attempted_key: String,
    cache: HashMap<String, QqSync>,
}

impl QqLyricsService {
    pub fn new() -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            tx,
            rx,
            pending_key: String::new(),
            attempted_key: String::new(),
            cache: HashMap::new(),
        }
    }

    pub fn reset(&mut self) {
        self.pending_key.clear();
        self.attempted_key.clear();
        while self.rx.try_recv().is_ok() {}
    }

    pub fn reset_track(&mut self) {
        self.pending_key.clear();
        self.attempted_key.clear();
    }

    /// 返回当前曲目的缓存歌词/试听信息；未命中时在后台发起一次本地缓存/搜索+详情+歌词请求。
    pub fn sync(
        &mut self,
        title: &str,
        artist: &str,
        album: &str,
        duration_ms: u64,
        key: &str,
        want_lyrics: bool,
    ) -> QqSync {
        loop {
            match self.rx.try_recv() {
                Ok((result_key, payload)) => {
                    self.cache.insert(result_key.clone(), payload);
                    if result_key == key {
                        self.pending_key.clear();
                        self.attempted_key = key.to_string();
                    }
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => break,
            }
        }
        if let Some(cached) = self.cache.get(key) {
            return cached.clone();
        }
        if want_lyrics && self.pending_key != key && self.attempted_key != key {
            let tx = self.tx.clone();
            let key_owned = key.to_string();
            let title_owned = title.to_string();
            let artist_owned = artist.to_string();
            let album_owned = album.to_string();
            let local_dirs = qq_lyric_cache_dirs();
            self.pending_key = key.to_string();
            let spawned = thread::Builder::new()
                .name("winx-qqmusic-lyrics".to_string())
                .spawn(move || {
                    let payload = load_payload(
                        &title_owned,
                        &artist_owned,
                        &album_owned,
                        duration_ms,
                        &local_dirs,
                    );
                    let _ = tx.send((key_owned, payload));
                });
            if spawned.is_err() {
                self.pending_key.clear();
                self.attempted_key = key.to_string();
            }
        }
        QqSync::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_qqmusic_sessions() {
        assert!(is_qqmusic_aumid("Tencent.QQMusic"));
        assert!(is_qqmusic_aumid("QQMusic.exe"));
        assert!(is_qqmusic_aumid("com.tencent.qqmusic"));
        assert!(!is_qqmusic_aumid("MSEdge"));
        assert!(!is_qqmusic_aumid("cloudmusic.exe"));
    }

    #[test]
    fn parses_search_response_and_matches_track() {
        let sample = r#"{
            "code": 0,
            "data": {
                "song": {
                    "count": 2,
                    "itemlist": [
                        {"mid": "000a2bMl33mXkU", "name": "悬溺", "singer": "葛东琪"},
                        {"mid": "002pxxCK49DqBg", "name": "《悬溺》葛东琪：悬上该有的天真", "singer": "沫碎颜"}
                    ]
                }
            }
        }"#;
        let matched = parse_search_response(sample, "悬溺", "葛东琪").expect("应匹配目标歌曲");
        assert_eq!(matched.song_mid, "000a2bMl33mXkU");
        assert_eq!(matched.title, "悬溺");
        assert_eq!(matched.artist, "葛东琪");
        assert!(parse_search_response(sample, "不存在的歌", "未知").is_none());
    }

    #[test]
    fn parses_lrc_response_with_metadata_and_entities() {
        let sample = r#"{
            "retcode": 0,
            "code": 0,
            "lyric": "[ti:平凡之路]\n[ar:朴树]\n[offset:0]\n[00:00.00]平凡之路 - 朴树\n[00:12.00]徘徊着的\n[00:13.40]在路上的 &amp; 远方\n"
        }"#;
        let parsed = parse_lyric_response(sample, 301_000).expect("应解析 LRC 歌词");
        assert_eq!(parsed.total_ms, Some(301_000));
        assert_eq!(parsed.line_at(12_500).unwrap().text, "徘徊着的");
        assert_eq!(parsed.line_at(14_000).unwrap().text, "在路上的 & 远方");
        assert!(parse_lyric_response(r#"{"retcode":0,"lyric":""}"#, 0).is_none());
    }

    #[test]
    fn generates_stripped_title_search_variants() {
        let queries = search_queries("Lucky + Go Girl (氛围节奏版)", "еяхат музыка / Marlow Vey");
        assert!(!queries.is_empty());
        assert!(queries
            .iter()
            .any(|query| query == "Lucky + Go Girl еяхат музыка / Marlow Vey"));
        assert!(queries
            .iter()
            .any(|query| query == "Lucky + Go Girl еяхат музыка"));
        assert!(queries.iter().any(|query| query == "Lucky + Go Girl"));
        assert_eq!(strip_title_qualifiers("Song（Live）[DJ版]"), "Song");
        assert_eq!(primary_artist("A / B / C"), "A");
    }

    #[test]
    fn matches_parenthetical_title_against_base_result() {
        let sample = r#"{
            "code": 0,
            "data": {
                "song": {
                    "count": 1,
                    "itemlist": [
                        {"mid": "004dwbAx31bALo", "name": "Lucky+Go Girl", "singer": "еяхат музыка/Marlow Vey"}
                    ]
                }
            }
        }"#;
        let matched = parse_search_response(
            sample,
            "Lucky + Go Girl (氛围节奏版)",
            "еяхат музыка / Marlow Vey",
        )
        .expect("括号限定词标题应匹配主标题结果");
        assert_eq!(matched.song_mid, "004dwbAx31bALo");
    }

    #[test]
    fn parses_track_detail_preview_offset() {
        let sample = r#"{
            "code": 0,
            "data": [{
                "title": "你比从前快乐 (Live)",
                "album": { "name": "范特西PLUS" },
                "interval": 202,
                "file": { "b_30s": 89564, "e_30s": 149564 }
            }]
        }"#;
        let detail = parse_detail_response(sample).expect("应解析歌曲详情");
        assert_eq!(detail.title, "你比从前快乐 (Live)");
        assert_eq!(detail.album, "范特西PLUS");
        let preview = detail.preview;
        assert_eq!(preview.full_duration_ms, 202_000);
        assert_eq!(preview.preview_start_ms, 89_564);
        assert_eq!(preview.preview_duration_ms, 60_000);
        // SMTC 只给出 60 秒试听片段时长时，歌词查找需叠加原曲起点。
        assert_eq!(preview.lyric_offset_for_timeline(60_055), 89_564);
        // 完整播放整曲时不叠加偏移。
        assert_eq!(preview.lyric_offset_for_timeline(202_000), 0);
        // 试听从 0 开始时无需偏移。
        let start_zero = QqPreview {
            full_duration_ms: 269_000,
            preview_start_ms: 0,
            preview_duration_ms: 60_000,
        };
        assert_eq!(start_zero.lyric_offset_for_timeline(60_000), 0);
        // 信息缺失时不偏移。
        assert_eq!(QqPreview::default().lyric_offset_for_timeline(60_000), 0);
        // 时间轴不与试听片段匹配（如完整播放）时不偏移。
        assert_eq!(preview.lyric_offset_for_timeline(120_000), 0);
    }

    #[test]
    fn parses_local_qrc_filenames() {
        assert_eq!(
            parse_local_qrc_name(
                "twenty one pilots - Overcompensate (Live in Columbus) - 263 - Supercycle (Live)_qm.qrc"
            ),
            Some((
                "twenty one pilots".to_string(),
                "Overcompensate (Live in Columbus)".to_string(),
                "Supercycle (Live)".to_string(),
                263
            ))
        );
        assert_eq!(
            parse_local_qrc_name("Artist - Song - Part 2 - 200 - Album - Deluxe_qm.qrc"),
            Some((
                "Artist".to_string(),
                "Song - Part 2".to_string(),
                "Album - Deluxe".to_string(),
                200
            ))
        );
        assert!(parse_local_qrc_name("Artist - Song - 200 - Album_qmts.qrc").is_none());
        assert!(parse_local_qrc_name("Artist - Song - 200 - Album_qmRoma.qrc").is_none());
        assert!(parse_local_qrc_name("not a qrc file.txt").is_none());
    }

    #[test]
    fn matches_detail_version_and_rejects_other_edition() {
        let live_detail = QqDetail {
            title: "Overcompensate (Live in Columbus)".to_string(),
            album: "Supercycle (Live)".to_string(),
            ..QqDetail::default()
        };
        assert!(detail_matches_version(
            &live_detail,
            "Overcompensate (Live in Columbus)",
            "Supercycle (Live)"
        ));
        let studio_detail = QqDetail {
            title: "Overcompensate".to_string(),
            album: "Overcompensate".to_string(),
            ..QqDetail::default()
        };
        assert!(!detail_matches_version(
            &studio_detail,
            "Overcompensate (Live in Columbus)",
            "Supercycle (Live)"
        ));
        let lucky_detail = QqDetail {
            title: "Lucky+Go Girl".to_string(),
            album: "BackgroundColor".to_string(),
            ..QqDetail::default()
        };
        assert!(detail_matches_version(
            &lucky_detail,
            "Lucky + Go Girl (氛围节奏版)",
            "BackgroundColor"
        ));
        assert!(!detail_matches_version(
            &studio_detail,
            "Overcompensate (Live in Columbus)",
            ""
        ));
    }

    #[test]
    fn uses_exact_local_qrc_cache_and_never_matches_studio_to_live() {
        let dir = std::env::temp_dir().join(format!(
            "winx-qq-qrc-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        let xml = concat!(
            "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n",
            "<QrcInfos>\n<QrcHeadInfo SaveTime=\"263\" Version=\"100\"/>\n",
            "<LyricInfo LyricCount=\"1\">\n",
            "<Lyric_1 LyricType=\"1\" LyricContent=\"",
            "[ti:Overcompensate (Live in Columbus)]\n[ar:twenty one pilots]\n[al:Supercycle (Live)]\n",
            "[1063,1167]Produced (1063,32)by：(1095,239)Paul (1334,240)Meany/(1574,192)Tyler (1766,240)Joseph(2006,224)\n",
            "[40558,3276]Diese (40558,456)kleine (41014,429)Insel (45143,504)hat (41947,312)mich (42259,257)zu (42747,224)einer (42971,216)Waffe (43187,216)gemacht(43403,431)\n",
            "\"/>"
        );
        let encrypted = qq_qrc::encrypt_local_qrc_for_test(xml);
        fs::write(
            dir.join(
                "twenty one pilots - Overcompensate (Live in Columbus) - 263 - Supercycle (Live)_qm.qrc",
            ),
            encrypted,
        )
        .unwrap();
        let dirs = vec![dir.clone()];
        let lyrics = find_local_qrc_in_dirs(
            &dirs,
            "Overcompensate (Live in Columbus)",
            "twenty one pilots",
            "Supercycle (Live)",
            60_055,
        )
        .expect("应命中本地 QRC 缓存");
        assert_eq!(
            lyrics.line_at(36_464).map(|line| line.text.as_str()),
            Some("Produced by：Paul Meany/Tyler Joseph")
        );
        assert_eq!(
            lyrics.line_at(43_000).map(|line| line.text.as_str()),
            Some("Diese kleine Insel hat mich zu einer Waffe gemacht")
        );
        // 录音室版不应错误使用 Live 版歌词。
        assert!(find_local_qrc_in_dirs(
            &dirs,
            "Overcompensate",
            "twenty one pilots",
            "Overcompensate",
            236_000,
        )
        .is_none());
        let _ = fs::remove_dir_all(&dir);
    }
}
